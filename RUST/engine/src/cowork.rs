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
    // 압축 폭탄만 막는 상한 — 6만 행 시트 하나가 풀면 30MB 쯤이다.
    const MAX_ZIP_ENTRIES: usize = 20_000;
    const MAX_ENTRY_BYTES: u64 = 256 * 1024 * 1024;
    const MAX_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(format!("archive exceeds max entry count ({MAX_ZIP_ENTRIES})"));
    }
    let mut out = HashMap::new();
    let mut total_bytes = 0u64;
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().to_string();
        if name.ends_with('/') {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if !(lower.ends_with(".xml") || lower.ends_with(".rels")) {
            continue;
        }
        if entry.size() > MAX_ENTRY_BYTES {
            return Err(format!("archive entry {name} exceeds size limit"));
        }
        use std::io::Read;
        let mut raw = Vec::new();
        entry
            .take(MAX_ENTRY_BYTES + 1)
            .read_to_end(&mut raw)
            .map_err(|e| format!("unreadable entry {name}: {e}"))?;
        if raw.len() as u64 > MAX_ENTRY_BYTES {
            return Err(format!("archive entry {name} exceeds decompressed size limit"));
        }
        total_bytes = total_bytes.saturating_add(raw.len() as u64);
        if total_bytes > MAX_TOTAL_BYTES {
            return Err("archive exceeds total decompressed size limit".to_string());
        }
        let buf = String::from_utf8(raw).map_err(|e| format!("unreadable entry {name}: {e}"))?;
        out.insert(name, buf);
    }
    Ok(out)
}

fn write_zip(path: &Path, entries: &HashMap<String, String>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    use std::io::Write;
    let file = crate::storage::create_new_file(path).map_err(|e| e.to_string())?;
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

/// XML 텍스트 이스케이프 — XML 1.0 이 담을 수 없는 제어 문자는 뺀다(남기면 문서가 열리지 않는다, BUG-038).
fn xml_escape(s: &str) -> String {
    crate::xlsx::escape_text(s)
}

/// 새 파일 도구는 기존 파일을 덮어쓰지 않는다 (excel·ppt 와 같은 규칙, BUG-013).
fn refuse_existing(path: &Path) -> Option<CoworkResult> {
    // 끊어진 링크도 "이미 있음" 으로 본다(`exists()` 는 링크가 가리키는 곳이 없으면 false).
    std::fs::symlink_metadata(path).is_ok()
        .then(|| CoworkResult::err(format!("file already exists: {} — choose a new name (existing files are never overwritten)", path.display())))
}

/// XML 엔티티 언이스케이프 — `xml_escape` 의 역.
fn xml_unescape(s: &str) -> String {
    crate::xlsx::decode_text(s)
}

// ---------------------------------------------------------------- docx

/// .docx 생성 — 원본 `cowork/document` 의 docx 생성.
pub fn docx_create(path: &Path, paragraphs: &[Value]) -> CoworkResult {
    if let Some(refused) = refuse_existing(path) {
        return refused;
    }
    // 문자열이 아닌 항목을 말없이 빼면 문서 내용이 사라진다.
    if let Some(i) = paragraphs.iter().position(|p| !p.is_string()) {
        return CoworkResult::err(format!("paragraphs[{i}] is not a string"));
    }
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
    let text: Vec<String> = extract_w_t_runs(doc)
        .into_iter()
        .map(|s| xml_unescape(&s))
        .collect();
    CoworkResult::ok(json!({ "path": path.to_string_lossy(), "paragraphs": text }))
}

/// `<w:t ...>...</w:t>` 런을 문서 순서대로 뽑는다 — 전체점검 QA(2026-12-04): 예전엔
/// `xml:space="preserve"` 속성이 **반드시** 있는 여는 태그만 찾아, 그 속성을 꼭 필요할 때만
/// 붙이는(이 포팅의 `docx_create`는 항상 붙이지만, 그래서 자체 왕복 시험은 늘 통과했다)
/// python-docx 기본 출력 같은 평범한 `<w:t>해당 없음`을 전부 건너뛰어 본문이 통째로
/// 빈 걸로 나왔다. 속성 유무·self-closing(빈 런, `<w:t/>`)과 무관하게 잡되, `<w:tbl>`·
/// `<w:tc>`·`<w:tr>` 같은 다른 "w:t" 로 시작하는 태그는 건드리지 않는다.
fn extract_w_t_runs(doc: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = doc;
    loop {
        let Some(s) = rest.find("<w:t") else { break };
        let after_prefix = &rest[s + 4..];
        match after_prefix.chars().next() {
            Some('>') | Some('/') | Some(' ') | Some('\t') | Some('\n') | Some('\r') => {}
            _ => {
                // `<w:tbl>`/`<w:tc>`/`<w:tr>` 등 — 이 시작 지점만 건너뛰고 계속 찾는다.
                rest = after_prefix;
                continue;
            }
        }
        let tag_region = &rest[s..];
        let Some(gt) = tag_region.find('>') else { break };
        let self_closing = tag_region[..gt].trim_end().ends_with('/');
        let after_open = &tag_region[gt + 1..];
        if self_closing {
            out.push(String::new());
            rest = after_open;
            continue;
        }
        let Some(close) = after_open.find("</w:t>") else { break };
        out.push(after_open[..close].to_string());
        rest = &after_open[close + "</w:t>".len()..];
    }
    out
}

// ---------------------------------------------------------------- pdf

const PDF_FONT_SIZE: f64 = 11.0;
/// 본문 폭 (612pt 용지 − 좌우 여백 56pt).
const PDF_TEXT_WIDTH: f64 = 500.0;
const PDF_LINES_PER_PAGE: usize = 46;

/// Helvetica 의 ASCII 32~126 글자 폭 (Adobe AFM, 1000 단위).
#[rustfmt::skip]
const HELVETICA_WIDTHS: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278,
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556,
    1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778,
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556,
    333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556,
    556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];

/// 폭에 맞춰 줄을 나눈다 — 가능하면 낱말 경계에서.
fn wrap_pdf_line(line: &str, width_of: &dyn Fn(char) -> f64) -> Vec<String> {
    let mut out = Vec::new();
    let mut current: Vec<char> = Vec::new();
    let mut width = 0.0;
    for ch in line.chars() {
        let w = width_of(ch);
        if width + w > PDF_TEXT_WIDTH && !current.is_empty() {
            let space = current.iter().rposition(|c| *c == ' ').filter(|i| *i > 0);
            let rest = match space {
                Some(i) => current.split_off(i + 1),
                None => Vec::new(),
            };
            out.push(current.iter().collect::<String>().trim_end().to_string());
            current = rest;
            width = current.iter().map(|c| width_of(*c)).sum();
            if width + w > PDF_TEXT_WIDTH && !current.is_empty() {
                out.push(current.iter().collect());
                current = Vec::new();
                width = 0.0;
            }
        }
        current.push(ch);
        width += w;
    }
    if !current.is_empty() || out.is_empty() {
        out.push(current.iter().collect());
    }
    out
}

/// 조판 결과 — 줄마다 출력 연산, 글꼴 객체, 대체한 글자.
struct PdfLayout {
    /// 줄 하나 = `Tm` 뒤에 붙는 연산들.
    lines: Vec<String>,
    /// 3번부터 차례로 붙는 객체 본문.
    font_objects: Vec<Vec<u8>>,
    /// 페이지의 `/Font` 자원.
    font_resources: String,
    font_names: Vec<String>,
    unsupported: Vec<char>,
}

fn layout_helvetica(lines: &[String]) -> PdfLayout {
    let width_of = |c: char| {
        let units = HELVETICA_WIDTHS.get((c as usize).wrapping_sub(32)).copied().unwrap_or(556);
        units as f64 * PDF_FONT_SIZE / 1000.0
    };
    let lines = lines
        .iter()
        .flat_map(|l| wrap_pdf_line(l, &width_of))
        .map(|l| format!("({}) Tj", pdf_escape(&l)))
        .collect();
    PdfLayout {
        lines,
        font_objects: vec![b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec()],
        font_resources: "/F1 3 0 R".into(),
        font_names: vec!["Helvetica".into()],
        unsupported: Vec::new(),
    }
}

/// 글꼴을 넣는 조판에서 쓰는 글꼴 하나.
struct UsedFont {
    font: crate::pdf_font::TrueType,
    name: String,
    /// 글리프 → 원래 글자 (복사·검색·읽기용).
    glyphs: std::collections::BTreeMap<u16, char>,
}

/// 필요한 글꼴을 차례로 열어 글자를 배정한다.
struct FontSet {
    pending: std::vec::IntoIter<std::path::PathBuf>,
    open: Vec<UsedFont>,
    chosen: std::collections::HashMap<char, Option<(usize, u16)>>,
}

impl FontSet {
    fn new(candidates: Vec<std::path::PathBuf>) -> Self {
        FontSet { pending: candidates.into_iter(), open: Vec::new(), chosen: Default::default() }
    }

    fn find(&mut self, ch: char) -> Option<(usize, u16)> {
        if let Some(found) = self.chosen.get(&ch) {
            return *found;
        }
        let mut found = self
            .open
            .iter()
            .enumerate()
            .find_map(|(i, used)| used.font.glyph(ch).map(|g| (i, g)));
        while found.is_none() {
            let Some(path) = self.pending.next() else { break };
            let Some(font) = std::fs::read(&path).ok().and_then(crate::pdf_font::TrueType::parse) else {
                continue;
            };
            let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let name = name.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
            found = font.glyph(ch).map(|g| (self.open.len(), g));
            self.open.push(UsedFont { font, name, glyphs: Default::default() });
        }
        if let Some((index, glyph)) = found {
            self.open[index].glyphs.entry(glyph).or_insert(ch);
        }
        self.chosen.insert(ch, found);
        found
    }
}

fn zlib(data: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Write;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).and_then(|_| encoder.finish()).map_err(|e| e.to_string())
}

fn stream_object(extra: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    let packed = zlib(data)?;
    let mut out = format!("<< /Length {} /Filter /FlateDecode{extra} >>\nstream\n", packed.len()).into_bytes();
    out.extend(packed);
    out.extend_from_slice(b"\nendstream");
    Ok(out)
}

fn to_unicode_cmap(glyphs: &std::collections::BTreeMap<u16, char>) -> String {
    let mut out = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    let pairs: Vec<(&u16, &char)> = glyphs.iter().collect();
    for block in pairs.chunks(100) {
        out.push_str(&format!("{} beginbfchar\n", block.len()));
        for (glyph, ch) in block {
            let mut units = [0u16; 2];
            let hex: String = ch.encode_utf16(&mut units).iter().map(|u| format!("{u:04X}")).collect();
            out.push_str(&format!("<{glyph:04X}> <{hex}>\n"));
        }
        out.push_str("endbfchar\n");
    }
    out.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    out
}

/// 글꼴 하나의 객체 5개 (Type0 · CIDFont · 설명 · 글꼴 파일 · ToUnicode). `first` 는 첫 객체 번호.
fn embedded_font_objects(index: usize, used: &UsedFont, first: usize) -> Result<Vec<Vec<u8>>, String> {
    let glyphs: std::collections::BTreeSet<u16> = used.glyphs.keys().copied().collect();
    let file = used
        .font
        .subset(&glyphs)
        .ok_or_else(|| format!("글꼴 {} 에서 글자를 꺼내지 못했습니다", used.name))?;
    let metrics = used
        .font
        .metrics()
        .ok_or_else(|| format!("글꼴 {} 의 치수를 읽지 못했습니다", used.name))?;
    // 부분집합 글꼴 이름에는 대문자 6자리 표식이 붙는다.
    let tag: String = (0..6).map(|i| (b'A' + ((index + i * 7) % 26) as u8) as char).collect();
    let name = format!("{tag}+{}", used.name);
    let widths: String = glyphs.iter().map(|g| format!("{g} [{}] ", used.font.width(*g))).collect();
    let [x0, y0, x1, y1] = metrics.bbox;
    Ok(vec![
        format!(
            "<< /Type /Font /Subtype /Type0 /BaseFont /{name} /Encoding /Identity-H /DescendantFonts [{} 0 R] /ToUnicode {} 0 R >>",
            first + 1,
            first + 4
        )
        .into_bytes(),
        format!(
            "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /{name} /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /FontDescriptor {} 0 R /CIDToGIDMap /Identity /DW 1000 /W [{}] >>",
            first + 2,
            widths.trim_end()
        )
        .into_bytes(),
        format!(
            "<< /Type /FontDescriptor /FontName /{name} /Flags 4 /FontBBox [{x0} {y0} {x1} {y1}] /ItalicAngle 0 /Ascent {} /Descent {} /CapHeight {} /StemV 80 /FontFile2 {} 0 R >>",
            metrics.ascent,
            metrics.descent,
            metrics.cap_height,
            first + 3
        )
        .into_bytes(),
        stream_object(&format!(" /Length1 {}", file.len()), &file)?,
        stream_object("", to_unicode_cmap(&used.glyphs).as_bytes())?,
    ])
}

fn layout_embedded(lines: &[String], candidates: Vec<std::path::PathBuf>) -> Result<PdfLayout, String> {
    let mut fonts = FontSet::new(candidates);
    let mut unsupported: Vec<char> = Vec::new();
    // 넣을 글꼴에 없는 글자는 '?' 로 바꾸고 결과에 알린다.
    let mut replaced: Vec<String> = Vec::new();
    for line in lines {
        let mut text = String::new();
        for ch in line.chars() {
            if ch == ' ' || fonts.find(ch).is_some() {
                text.push(ch);
            } else {
                if !unsupported.contains(&ch) {
                    unsupported.push(ch);
                }
                text.push('?');
            }
        }
        replaced.push(text);
    }
    fonts.find(' ');
    fonts.find('?');
    if fonts.open.iter().all(|f| f.glyphs.is_empty()) {
        return Err(
            "이 컴퓨터에서 PDF에 넣을 수 있는 글꼴(TrueType)을 찾지 못해, 한글 등 비ASCII 문서를 만들 수 없습니다."
                .to_string(),
        );
    }
    let widths: std::collections::HashMap<char, f64> = fonts
        .chosen
        .iter()
        .filter_map(|(c, found)| {
            let (index, glyph) = (*found)?;
            Some((*c, fonts.open[index].font.width(glyph) as f64 * PDF_FONT_SIZE / 1000.0))
        })
        .collect();
    let width_of = |c: char| widths.get(&c).copied().unwrap_or(PDF_FONT_SIZE);
    let wrapped: Vec<String> = replaced.iter().flat_map(|l| wrap_pdf_line(l, &width_of)).collect();

    // 실제로 쓰인 글꼴만 넣고, 번호를 다시 매긴다.
    let used: Vec<usize> = (0..fonts.open.len()).filter(|i| !fonts.open[*i].glyphs.is_empty()).collect();
    let mut out_lines = Vec::with_capacity(wrapped.len());
    for line in &wrapped {
        let mut ops = String::new();
        let mut run: Option<(usize, String)> = None;
        for ch in line.chars() {
            let Some((index, glyph)) = fonts.find(ch) else { continue };
            let slot = used.iter().position(|i| *i == index).unwrap_or(0) + 1;
            match &mut run {
                Some((current, hex)) if *current == slot => hex.push_str(&format!("{glyph:04X}")),
                _ => {
                    if let Some((current, hex)) = run.take() {
                        ops.push_str(&format!("/F{current} 11 Tf <{hex}> Tj "));
                    }
                    run = Some((slot, format!("{glyph:04X}")));
                }
            }
        }
        if let Some((current, hex)) = run {
            ops.push_str(&format!("/F{current} 11 Tf <{hex}> Tj"));
        }
        out_lines.push(ops.trim_end().to_string());
    }
    let mut font_objects = Vec::new();
    let mut resources = Vec::new();
    let mut names = Vec::new();
    for (slot, index) in used.iter().enumerate() {
        let first = 3 + font_objects.len();
        resources.push(format!("/F{} {first} 0 R", slot + 1));
        names.push(fonts.open[*index].name.clone());
        font_objects.extend(embedded_font_objects(slot, &fonts.open[*index], first)?);
    }
    Ok(PdfLayout {
        lines: out_lines,
        font_objects,
        font_resources: resources.join(" "),
        font_names: names,
        unsupported,
    })
}

/// 카탈로그·페이지를 붙여 파일 바이트와 쪽 수를 만든다.
fn assemble_pdf(layout: &PdfLayout) -> (Vec<u8>, usize) {
    let chunks: Vec<&[String]> = layout.lines.chunks(PDF_LINES_PER_PAGE).collect();
    let first_page = 3 + layout.font_objects.len();
    let kids: Vec<String> = (0..chunks.len()).map(|i| format!("{} 0 R", first_page + i * 2)).collect();
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), chunks.len()).into_bytes(),
    ];
    objects.extend(layout.font_objects.iter().cloned());
    for (index, chunk) in chunks.iter().enumerate() {
        let content_id = first_page + index * 2 + 1;
        let mut content = format!("BT\n/F1 {PDF_FONT_SIZE} Tf\n14.5 TL\n");
        let mut y = 738.0f64;
        for ops in *chunk {
            content.push_str(&format!("1 0 0 1 56 {y:.1} Tm {ops}\n"));
            y -= 14.5;
        }
        content.push_str("ET\n");
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {content_id} 0 R /Resources << /Font << {} >> >> >>",
                layout.font_resources
            )
            .into_bytes(),
        );
        objects.push(format!("<< /Length {} >>\nstream\n{content}endstream", content.len()).into_bytes());
    }

    // 머리말 둘째 줄은 순수 ASCII 주석 — ASCII 문서를 글로 검사할 수 있게 한다.
    let mut pdf = Vec::<u8>::from(b"%PDF-1.4\n%connect-code\n".as_slice());
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend(format!("{} 0 obj\n", index + 1).into_bytes());
        pdf.extend(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref_start = pdf.len();
    pdf.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).into_bytes());
    for offset in &offsets {
        pdf.extend(format!("{offset:010} 00000 n \n").into_bytes());
    }
    pdf.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_start}\n%%EOF\n",
            objects.len() + 1
        )
        .into_bytes(),
    );
    (pdf, chunks.len())
}

/// .pdf 생성 — 자동 줄바꿈 · 다중 페이지. 비ASCII 문서는 시스템 글꼴의 필요한 글자를 파일에
/// 넣는다 (`BUG-005`).
pub fn pdf_create(path: &Path, lines: &[Value]) -> CoworkResult {
    pdf_create_with_fonts(path, lines, crate::pdf_font::system_font_candidates())
}

fn pdf_create_with_fonts(path: &Path, lines: &[Value], candidates: Vec<std::path::PathBuf>) -> CoworkResult {
    if let Some(refused) = refuse_existing(path) {
        return refused;
    }
    if let Some(i) = lines.iter().position(|l| !l.is_string()) {
        return CoworkResult::err(format!("lines[{i}] is not a string"));
    }
    let raw_lines: Vec<&str> = lines.iter().filter_map(|l| l.as_str()).collect();
    if raw_lines.is_empty() {
        return CoworkResult::err("pdf_create requires at least one line");
    }
    // 줄 안의 줄바꿈은 나누고, 탭은 공백으로, 그 밖의 제어 문자는 뺀다.
    let source: Vec<String> = raw_lines
        .iter()
        .flat_map(|l| l.split('\n'))
        .map(|l| l.replace('\t', "    ").chars().filter(|c| !c.is_control()).collect())
        .collect();
    let layout = if source.iter().all(|l| l.is_ascii()) {
        layout_helvetica(&source)
    } else {
        match layout_embedded(&source, candidates) {
            Ok(layout) => layout,
            Err(e) => return CoworkResult::err(e),
        }
    };
    let (pdf, pages) = assemble_pdf(&layout);
    if let Some(parent) = path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            return CoworkResult::err(e.to_string());
        }
    }
    if let Err(e) = crate::storage::write_new_file(path, &pdf) {
        return CoworkResult::err(e.to_string());
    }
    let mut result = json!({
        "path": path.to_string_lossy(),
        "lines": raw_lines.len(),
        "wrappedLines": layout.lines.len(),
        "pages": pages,
        "fonts": layout.font_names,
    });
    if !layout.unsupported.is_empty() {
        let listed: String = layout.unsupported.iter().take(30).collect();
        result["unsupportedCharacters"] = json!(listed);
        result["warning"] = json!(format!(
            "글꼴에 없는 글자 {}종을 '?' 로 바꿨습니다: {listed}",
            layout.unsupported.len()
        ));
    }
    CoworkResult::ok(result)
}

/// PDF 객체 하나 — 사전 글과 (압축을 푼) 스트림.
struct PdfObject {
    id: u32,
    dict: String,
    stream: Option<Vec<u8>>,
}

fn pdf_objects(raw: &[u8]) -> Vec<PdfObject> {
    let find = |from: usize, needle: &[u8]| {
        raw.get(from..)?.windows(needle.len()).position(|w| w == needle).map(|p| from + p)
    };
    let header = regex::bytes::Regex::new(r"(?-u)(\d+)\s+\d+\s+obj\b").expect("고정 정규식");
    let mut out = Vec::new();
    let mut at = 0usize;
    while let Some(found) = header.captures_at(raw, at) {
        let whole = found.get(0).expect("전체 일치");
        let id = std::str::from_utf8(&found[1]).ok().and_then(|v| v.parse().ok()).unwrap_or(0);
        let body = whole.end();
        let end = find(body, b"endobj").unwrap_or(raw.len());
        match find(body, b"stream").filter(|s| *s < end) {
            None => {
                out.push(PdfObject { id, dict: String::from_utf8_lossy(&raw[body..end]).into_owned(), stream: None });
                at = end;
            }
            Some(start) => {
                let dict = String::from_utf8_lossy(&raw[body..start]).into_owned();
                let mut data_at = start + b"stream".len();
                while matches!(raw.get(data_at), Some(b'\r' | b'\n')) {
                    data_at += 1;
                }
                // 길이가 직접 적혀 있으면 그것을, 아니면 끝 표시를 찾는다.
                let declared = regex::Regex::new(r"/Length\s+(\d+)\s*(?:/|>>)")
                    .ok()
                    .and_then(|re| re.captures(&dict).and_then(|c| c[1].parse::<usize>().ok()))
                    // Y-02: 선언 길이가 `usize::MAX` 근처여도 덧셈이 넘치지 않게 한다(넘치면 release 에서 되감겨 슬라이스가 깨진다).
                    .and_then(|n| data_at.checked_add(n))
                    .filter(|end| *end <= raw.len());
                let data_end = declared
                    .or_else(|| find(data_at, b"endstream"))
                    .unwrap_or(raw.len());
                let data = &raw[data_at..data_end];
                // 전체점검 QA(2026-12-04): `/Filter`가 배열로 체이닝되면(`[/ASCII85Decode
                // /FlateDecode]`, reportlab 기본 출력에서 흔함) 예전엔 `/FlateDecode`가
                // dict 문자열에 있다는 것만 보고 **원본(아직 ASCII85 인) 바이트**를 바로
                // zlib 해제해 항상 실패했다(`.ok()`가 그 실패를 조용히 삼켜 스트림이
                // `None`이 되고, 본문 추출이 그 객체를 그냥 건너뛰어 전체 텍스트가 비었는데도
                // `ok:true`로 돌아갔다). 배열 안의 순서대로 ASCII85 → Flate 를 차례로 푼다.
                let ascii85_decoded = if dict.contains("/ASCII85Decode") || dict.contains("/A85") {
                    decode_ascii85(data)
                } else {
                    Some(data.to_vec())
                };
                let stream = ascii85_decoded.and_then(|bytes| {
                    if dict.contains("/FlateDecode") {
                        use std::io::Read;
                        let mut plain = Vec::new();
                        flate2::read::ZlibDecoder::new(bytes.as_slice())
                            .take(64 * 1024 * 1024)
                            .read_to_end(&mut plain)
                            .ok()
                            .map(|_| plain)
                    } else {
                        Some(bytes)
                    }
                });
                out.push(PdfObject { id, dict, stream });
                at = find(data_end, b"endobj").unwrap_or(raw.len());
            }
        }
    }
    out
}

/// Adobe ASCII85(Base85) 디코더 — PDF `/ASCII85Decode` 필터. `z`는 4바이트 0 묶음 하나,
/// `~`(보통 `~>`)는 끝 표시, 앞의 `<~` 시작 표시는(있으면) 건너뛴다. 마지막 불완전한 묶음은
/// `u`(최댓값)로 채워 디코딩한 뒤 원래 글자 수만큼만 쓴다(표준 규약).
fn decode_ascii85(data: &[u8]) -> Option<Vec<u8>> {
    let data = data.strip_prefix(b"<~").unwrap_or(data);
    let mut out = Vec::new();
    let mut group = [0u8; 5];
    let mut group_len = 0usize;
    for &b in data {
        if b == b'~' {
            break;
        }
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'z' && group_len == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        if !(b'!'..=b'u').contains(&b) {
            return None;
        }
        group[group_len] = b - b'!';
        group_len += 1;
        if group_len == 5 {
            let value = group.iter().fold(0u32, |acc, &g| acc.wrapping_mul(85).wrapping_add(g as u32));
            out.extend_from_slice(&value.to_be_bytes());
            group_len = 0;
        }
    }
    if group_len > 0 {
        let n = group_len;
        for g in group.iter_mut().skip(n) {
            *g = 84; // 'u' - '!' — 남은 자리를 최댓값으로 채운다(표준 규약).
        }
        let value = group.iter().fold(0u32, |acc, &g| acc.wrapping_mul(85).wrapping_add(g as u32));
        out.extend_from_slice(&value.to_be_bytes()[..n - 1]);
    }
    Some(out)
}

fn hex_units(hex: &str) -> Vec<u16> {
    let clean: Vec<u8> = hex.bytes().filter(|b| b.is_ascii_hexdigit()).collect();
    clean
        .chunks(4)
        .filter_map(|c| u16::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok())
        .collect()
}

/// ToUnicode CMap 의 `bfchar` · `bfrange` → 코드 → 글.
fn parse_to_unicode(cmap: &str) -> std::collections::HashMap<u16, String> {
    let mut map = std::collections::HashMap::new();
    let token = regex::Regex::new(r"<([0-9A-Fa-f\s]*)>").expect("고정 정규식");
    for (open, close, width) in [("beginbfchar", "endbfchar", 2usize), ("beginbfrange", "endbfrange", 3)] {
        for block in cmap.split(open).skip(1) {
            let block = block.split(close).next().unwrap_or("");
            let tokens: Vec<Vec<u16>> = token.captures_iter(block).map(|c| hex_units(&c[1])).collect();
            for entry in tokens.chunks(width) {
                if entry.len() < width || entry[0].is_empty() {
                    continue;
                }
                let target = &entry[width - 1];
                let first = entry[0][0];
                let last = if width == 3 { entry[1].first().copied().unwrap_or(first) } else { first };
                for (step, code) in (first..=last).enumerate().take(4096) {
                    let mut units = target.clone();
                    if let Some(tail) = units.last_mut() {
                        *tail = tail.wrapping_add(step as u16);
                    }
                    map.insert(code, String::from_utf16_lossy(&units));
                }
            }
        }
    }
    map
}

/// ToUnicode 가 있는 PDF 의 글 — `Tm` 하나가 한 줄이고, 글꼴마다 다른 표로 해석한다.
/// 한 번에 읽는 쪽 수 — 이보다 긴 문서는 나눠 읽는다(plan2 P2-26).
const PDF_PAGES_PER_READ: usize = 20;

/// 쪽 순서대로 각 쪽의 내용 객체 번호. `/Pages` 나무를 따라가고, 뿌리를 못 찾으면 비운다.
fn pdf_page_contents(objects: &[PdfObject]) -> Vec<Vec<u32>> {
    let is_tree = regex::Regex::new(r"/Type\s*/Pages\b").expect("고정 정규식");
    let is_page = regex::Regex::new(r"/Type\s*/Page\b").expect("고정 정규식");
    let kids = regex::Regex::new(r"/Kids\s*\[([^\]]*)\]").expect("고정 정규식");
    let contents = regex::Regex::new(r"/Contents\s*(\[[^\]]*\]|\d+\s+\d+\s+R)").expect("고정 정규식");
    let refs = regex::Regex::new(r"(\d+)\s+\d+\s+R").expect("고정 정규식");
    let numbers = |text: &str| refs.captures_iter(text).filter_map(|c| c[1].parse::<u32>().ok()).collect::<Vec<_>>();
    let by_id: std::collections::HashMap<u32, &PdfObject> = objects.iter().map(|o| (o.id, o)).collect();
    let Some(root) = objects.iter().find(|o| is_tree.is_match(&o.dict) && !o.dict.contains("/Parent")) else {
        return Vec::new();
    };
    let mut pages = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![root.id];
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let Some(object) = by_id.get(&id) else { continue };
        if is_page.is_match(&object.dict) {
            pages.push(contents.captures(&object.dict).map(|c| numbers(&c[1])).unwrap_or_default());
        } else if let Some(found) = kids.captures(&object.dict) {
            stack.extend(numbers(&found[1]).into_iter().rev());
        }
    }
    pages
}

/// `"3"` 또는 `"2-5"` — 1부터 세는 쪽 범위.
fn parse_page_range(text: &str, total: usize) -> Result<(usize, usize), String> {
    let bad = || format!("pages must look like \"3\" or \"2-5\" (this PDF has {total} pages)");
    let (from, to) = text.split_once('-').unwrap_or((text, text));
    let from: usize = from.trim().parse().map_err(|_| bad())?;
    let to: usize = to.trim().parse().map_err(|_| bad())?;
    if from == 0 || to < from || from > total {
        return Err(bad());
    }
    Ok((from, to.min(total).min(from + PDF_PAGES_PER_READ - 1)))
}

fn extract_mapped_text(objects: &[PdfObject], only: Option<&[u32]>) -> Option<Vec<String>> {
    let reference = regex::Regex::new(r"/ToUnicode\s+(\d+)\s+\d+\s+R").expect("고정 정규식");
    let mut tables = std::collections::HashMap::new();
    for object in objects {
        let Some(found) = reference.captures(&object.dict) else { continue };
        let target: u32 = found[1].parse().unwrap_or(0);
        if let Some(cmap) = objects.iter().find(|o| o.id == target).and_then(|o| o.stream.as_ref()) {
            tables.insert(object.id, parse_to_unicode(&String::from_utf8_lossy(cmap)));
        }
    }
    if tables.is_empty() {
        return None;
    }
    let fonts = regex::Regex::new(r"/Font\s*<<([^>]*)>>").expect("고정 정규식");
    let resource = regex::Regex::new(r"/([A-Za-z0-9_.+-]+)\s+(\d+)\s+\d+\s+R").expect("고정 정규식");
    let mut names = std::collections::HashMap::new();
    for object in objects {
        for block in fonts.captures_iter(&object.dict) {
            for entry in resource.captures_iter(&block[1]) {
                names.insert(entry[1].to_string(), entry[2].parse::<u32>().unwrap_or(0));
            }
        }
    }
    let operator = regex::Regex::new(r"/([A-Za-z0-9_.+-]+)\s+[\d.]+\s+Tf|<([0-9A-Fa-f\s]*)>\s*Tj|\sTm\b|\sT[dD]\b|T\*")
        .expect("고정 정규식");
    let mut lines = Vec::new();
    let chosen: Vec<&PdfObject> = match only {
        Some(ids) => ids.iter().filter_map(|id| objects.iter().find(|o| o.id == *id)).collect(),
        None => objects.iter().collect(),
    };
    for object in chosen {
        let Some(stream) = &object.stream else { continue };
        let content = String::from_utf8_lossy(stream);
        if !content.contains("BT") || content.contains("begincmap") {
            continue;
        }
        let mut font = String::new();
        let mut line = String::new();
        for found in operator.captures_iter(&content) {
            if let Some(name) = found.get(1) {
                font = name.as_str().to_string();
            } else if let Some(hex) = found.get(2) {
                match names.get(&font).and_then(|id| tables.get(id)) {
                    Some(table) => {
                        for code in hex_units(hex.as_str()) {
                            line.push_str(table.get(&code).map(String::as_str).unwrap_or("\u{fffd}"));
                        }
                    }
                    None => line.push_str(&decode_pdf_hex(hex.as_str()).unwrap_or_default()),
                }
            } else if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
        }
        if !line.is_empty() {
            lines.push(line);
        }
    }
    Some(lines)
}

/// .pdf 텍스트 읽기 — `%PDF-` 시그니처 검증 후, 글자표(ToUnicode)가 있으면 그것으로, 없으면
/// `(ascii) Tj` 및 `<utf16be-hex> Tj` 를 읽는다 (`BUG-003` · `BUG-022`).
pub fn pdf_read(path: &Path) -> CoworkResult {
    pdf_read_pages(path, None)
}

/// `pages` 를 주거나 문서가 20쪽을 넘으면 그 쪽들만 읽는다. 쪽을 가를 수 없는 문서는 전체를 돌려준다.
pub fn pdf_read_pages(path: &Path, wanted: Option<&str>) -> CoworkResult {
    // B-06: 통째로 메모리에 올리므로 크기 상한을 둔다(다른 문서 읽기 도구의 상한과 같은 규모).
    const MAX_PDF_BYTES: u64 = 64 * 1024 * 1024;
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.len() > MAX_PDF_BYTES {
            return CoworkResult::err(format!(
                "PDF is too large to read ({} MiB, limit {} MiB): {}",
                meta.len() / (1024 * 1024),
                MAX_PDF_BYTES / (1024 * 1024),
                path.display()
            ));
        }
    }
    let raw = match std::fs::read(path) {
        Ok(r) => r,
        Err(e) => return CoworkResult::err(e.to_string()),
    };
    let head_check = &raw[..raw.len().min(64)];
    if !head_check.windows(5).any(|w| w == b"%PDF-") {
        return CoworkResult::err(format!("not a valid PDF file (missing %PDF- header): {}", path.display()));
    }
    let objects = pdf_objects(&raw);
    let by_page = pdf_page_contents(&objects);
    let mut selected: Option<(usize, usize, Vec<String>)> = None;
    if !by_page.is_empty() && (wanted.is_some() || by_page.len() > PDF_PAGES_PER_READ) {
        let (from, to) = match wanted {
            Some(text) => match parse_page_range(text, by_page.len()) {
                Ok(range) => range,
                Err(e) => return CoworkResult::err(e),
            },
            None => (1, PDF_PAGES_PER_READ),
        };
        let ids: Vec<u32> = by_page[from - 1..to].iter().flatten().copied().collect();
        let lines = extract_mapped_text(&objects, Some(&ids)).unwrap_or_else(|| {
            ids.iter()
                .filter_map(|id| objects.iter().find(|o| o.id == *id)?.stream.as_ref())
                .flat_map(|stream| extract_pdf_text(&String::from_utf8_lossy(stream)))
                .collect()
        });
        // 쪽의 글이 다른 객체(Form)에 있으면 아무것도 안 나온다 — 쪽을 지정하지 않았을 때만 전체를 읽는다.
        // 일부 쪽만 지정했을 때 전체를 돌려주면 다른 쪽의 글이 그 쪽의 글처럼 보인다(전 쪽 지정은 섞일 것이 없다).
        let some_pages = wanted.is_some() && (from, to) != (1, by_page.len());
        if some_pages || lines.iter().any(|line| !line.trim().is_empty()) {
            selected = Some((from, to, lines));
        }
    }
    let range = selected.as_ref().map(|(from, to, _)| (*from, *to));
    let lines = selected.map(|(_, _, lines)| lines).or_else(|| extract_mapped_text(&objects, None)).unwrap_or_else(|| {
        let mut lines = extract_pdf_text(&String::from_utf8_lossy(&raw));
        // 압축된 스트림은 푼 뒤에 읽는다.
        for object in objects.iter().filter(|o| o.dict.contains("/FlateDecode")) {
            if let Some(stream) = &object.stream {
                lines.extend(extract_pdf_text(&String::from_utf8_lossy(stream)));
            }
        }
        lines
    });
    let page = regex::Regex::new(r"/Type\s*/Page\b").expect("고정 정규식");
    let pages = objects
        .iter()
        .filter(|o| page.is_match(&o.dict))
        .count()
        .max(by_page.len())
        .max(if lines.is_empty() { 0 } else { 1 });
    let mut result = json!({
        "path": path.to_string_lossy(),
        "pages": pages,
        // plan2 P2-26: 같은 내용을 "lines" 배열로 또 싣던 것을 뺐다 — 매 호출 토큰이 두 배였다.
        "text": lines.join("\n"),
    });
    match range {
        Some((from, to)) => {
            result["pagesRead"] = json!(format!("{from}-{to}"));
            if to < pages {
                result["note"] = json!(format!("pages {from}-{to} of {pages}; read more with pages=\"{}-{}\"", to + 1, (to + PDF_PAGES_PER_READ).min(pages)));
            }
        }
        None if wanted.is_some() => {
            result["note"] = json!("this PDF could not be split into pages, so the whole text is returned");
        }
        None => {}
    }
    // B-06: 글자를 하나도 못 읽었으면 "빈 문서" 로 오해하지 않게 알린다.
    if lines.iter().all(|line| line.trim().is_empty()) {
        result["warning"] = json!(match range {
            Some(_) if wanted.is_some() && by_page.len() <= PDF_PAGES_PER_READ =>
                "no text could be extracted from these pages; omit `pages` to read the whole document",
            Some(_) if wanted.is_some() =>
                "no text could be extracted from these pages — they may be blank, scanned images, or keep their text where it cannot be placed on a page",
            _ => "no text could be extracted — the PDF may be scanned images, encrypted, damaged, or use fonts this reader cannot decode",
        });
    }
    CoworkResult::ok(result)
}

fn pdf_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('(', "\\(").replace(')', "\\)")
}

fn decode_pdf_hex(hex_str: &str) -> Option<String> {
    let clean: String = hex_str.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if clean.is_empty() || clean.len() % 2 != 0 || !clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..clean.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&clean[i..i + 2], 16).ok())
        .collect();
    let bytes = bytes?;
    if bytes.len() >= 2 && bytes.len() % 2 == 0 {
        let slice = if bytes.starts_with(&[0xFE, 0xFF]) { &bytes[2..] } else { &bytes[..] };
        let units: Vec<u16> = slice.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        if let Ok(s) = String::from_utf16(&units) {
            return Some(s);
        }
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// PDF 콘텐츠의 `(text) Tj` 및 `<hex> Tj` 에서 텍스트 추출.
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
            let after = text.get(j + 1..).unwrap_or("").trim_start();
            if after.starts_with("Tj") || after.starts_with("TJ") {
                out.push(String::from_utf8_lossy(&buf).to_string());
            }
            i = j + 1;
        } else if bytes[i] == b'<' && bytes.get(i + 1) != Some(&b'<') {
            let start = i + 1;
            if let Some(end_rel) = bytes[start..].iter().position(|&b| b == b'>') {
                let end = start + end_rel;
                let inner = String::from_utf8_lossy(&bytes[start..end]);
                let after = text[end + 1..].trim_start();
                if (after.starts_with("Tj") || after.starts_with("TJ"))
                    && inner.chars().all(|c| c.is_ascii_hexdigit() || c.is_ascii_whitespace())
                {
                    if let Some(decoded) = decode_pdf_hex(&inner) {
                        if !decoded.is_empty() {
                            out.push(decoded);
                        }
                    }
                }
                i = end + 1;
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    out
}

// ---------------------------------------------------------------- image (PNG)

const MAX_IMAGE_SIDE: u32 = 16_384;
const MAX_IMAGE_PIXELS: u64 = 40_000_000;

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
    // 크기 제한이 없으면 수십 GB 를 만들려다 몇 분씩 멈춘다(BUG-052).
    if width > MAX_IMAGE_SIDE || height > MAX_IMAGE_SIDE || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        return CoworkResult::err(format!(
            "image_create supports up to {MAX_IMAGE_SIDE} px per side and {MAX_IMAGE_PIXELS} pixels in total"
        ));
    }
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) {
        return CoworkResult::err("image_create writes PNG only — use a .png path");
    }
    if let Some(refused) = refuse_existing(path) {
        return refused;
    }
    // 단색 RGB 픽셀을 펼쳐 공용 인코더로 — 필터 없음(0) · 기본 압축은 예전과 바이트 동일하다.
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 3);
    for _ in 0..(u64::from(width) * u64::from(height)) {
        pixels.extend_from_slice(&rgb);
    }
    let png = match encode_png_rgb(width, height, &pixels, PngFilter::None, flate2::Compression::default()) {
        Ok(b) => b,
        Err(e) => return CoworkResult::err(e.to_string()),
    };
    if let Some(parent) = path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            return CoworkResult::err(e.to_string());
        }
    }
    match crate::storage::write_new_file(path, &png) {
        Ok(()) => CoworkResult::ok(json!({
            "path": path.to_string_lossy(),
            "width": width,
            "height": height,
            "bytes": png.len(),
        })),
        Err(e) => CoworkResult::err(e.to_string()),
    }
}

/// PNG 메타데이터 읽기 — IHDR 에서 width/height/bitdepth/colortype (SEC-H10: 26바이트 헤더만 읽고 OOB 패닉 방지).
pub fn image_read(path: &Path) -> CoworkResult {
    use std::io::Read;
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => return CoworkResult::err(e.to_string()),
    };
    let mut raw = Vec::with_capacity(26);
    if let Err(e) = file.take(26).read_to_end(&mut raw) {
        return CoworkResult::err(e.to_string());
    }
    if raw.len() < 26 || &raw[0..8] != &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A] {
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

/// PNG 스캔라인 필터 — `Sub` 는 화면 이미지처럼 가로로 매끄러운 그림에서 크기를 크게 줄인다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PngFilter {
    None,
    Sub,
}

/// RGB 8bit 를 PNG 로 — `rgb.len() == width*height*3`. `image_create` 와 데스크톱 스크린샷이 함께 쓴다.
pub fn encode_png_rgb(
    width: u32,
    height: u32,
    rgb: &[u8],
    filter: PngFilter,
    level: flate2::Compression,
) -> std::io::Result<Vec<u8>> {
    use std::io::Write;
    let row = width as usize * 3;
    if width == 0 || height == 0 || rgb.len() != row * height as usize {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("PNG pixel buffer is {} bytes, expected {}x{}x3", rgb.len(), width, height),
        ));
    }
    // 스캔라인 — 각 줄에 filter byte + width*3 바이트.
    let mut raw = Vec::with_capacity((row + 1) * height as usize);
    for line in rgb.chunks_exact(row) {
        match filter {
            PngFilter::None => {
                raw.push(0u8);
                raw.extend_from_slice(line);
            }
            PngFilter::Sub => {
                raw.push(1u8);
                for (i, &b) in line.iter().enumerate() {
                    // 같은 줄 왼쪽 픽셀의 같은 채널(3바이트 앞)을 뺀다. 줄 첫 픽셀은 그대로.
                    let left = if i >= 3 { line[i - 3] } else { 0 };
                    raw.push(b.wrapping_sub(left));
                }
            }
        }
    }
    // IDAT — zlib 압축.
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), level);
    encoder.write_all(&raw)?;
    let idat = encoder.finish()?;
    // PNG 조립.
    let mut png = Vec::with_capacity(idat.len() + 64);
    png.extend_from_slice(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
    png.extend_from_slice(&png_chunk(b"IHDR", &png_ihdr(width, height)));
    png.extend_from_slice(&png_chunk(b"IDAT", &idat));
    png.extend_from_slice(&png_chunk(b"IEND", &[]));
    Ok(png)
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
        "n": n.clamp(1, 1),
        "size": format_image_size(w, h, model),
        "response_format": "b64_json",
    });
    let default_fetcher = crate::integrations::DefaultIntegrationFetcher::new(false);
    let fetcher: &dyn crate::integrations::IntegrationFetcherTrait =
        fetcher.map(|f| f.as_ref()).unwrap_or(&default_fetcher);
    let api_key = std::env::var("OPENAI_API_KEY").unwrap_or_default();
    // B-3: `post` 의 마지막 인자는 Authorization 헤더 **값 전체**다 — 접두 없는 키는 거부된다.
    let authorization = if api_key.trim().is_empty() { String::new() } else { format!("Bearer {}", api_key.trim()) };
    let (status, text) = match fetcher.post(&url, &body.to_string(), &authorization) {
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
/// `image_generate` 는 지원하지 않는다고 답한다 — 도구 목록에 없고 만든 이미지를 파일로 저장하지도 않는다 (AG-04).
pub fn run_tool(
    name: &str,
    input: &Value,
    cwd: &Path,
    _fetcher: Option<&crate::integrations::IntegrationFetcher>,
) -> CoworkResult {
    let path = input["path"].as_str().unwrap_or("").trim();
    // A-04: an empty path used to fall back to `<cwd>/out` and silently create/read a stray file.
    if path.is_empty() && name != "image_generate" {
        return CoworkResult::err(format!("{name}: path is required"));
    }
    let p = {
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
        "pdf_read" => match &input["pages"] {
            Value::Null => pdf_read(&p),
            Value::String(text) => pdf_read_pages(&p, Some(text)),
            other => pdf_read_pages(&p, Some(&other.to_string())),
        },
        "image_create" => {
            let side = |k: &str| u32::try_from(input[k].as_u64().unwrap_or(1)).unwrap_or(u32::MAX);
            let w = side("width");
            let h = side("height");
            // 도구 스키마는 `r`·`g`·`b` 인데 `rgb` 배열만 읽어 항상 검정이었다(BUG-022). 둘 다 받는다.
            let mut rgb = [0u8; 3];
            for (i, key) in ["r", "g", "b"].iter().enumerate() {
                let given = input.get(*key).filter(|v| !v.is_null()).or_else(|| input["rgb"].get(i));
                if let Some(v) = given {
                    match v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())) {
                        Some(n) if (0.0..=255.0).contains(&n) => rgb[i] = n.round() as u8,
                        _ => return CoworkResult::err(format!("color value {key} must be a number from 0 to 255")),
                    }
                }
            }
            image_create(&p, w, h, rgb)
        }
        "image_read" => image_read(&p),
        "image_generate" => CoworkResult::err(crate::i18n::tr(
            "IMAGE_CAPABILITY_NOT_SUPPORTED: 이미지 생성(image_generate)은 지원하지 않습니다.",
            "IMAGE_CAPABILITY_NOT_SUPPORTED: image generation (image_generate) is not supported.",
        )),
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

    /// B-06: 텍스트를 못 꺼낸 PDF 는 빈 성공이 아니라 경고를 붙인다.
    #[test]
    fn a_long_pdf_is_read_twenty_pages_at_a_time() {
        let d = ws();
        let p = d.join("long.pdf");
        let mut pdf = String::from("%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        let kids: String = (0..30).map(|i| format!("{} 0 R ", 10 + i * 2)).collect();
        pdf.push_str(&format!("2 0 obj\n<< /Type /Pages /Kids [{kids}] /Count 30 >>\nendobj\n"));
        for i in 0..30 {
            let (page, content) = (10 + i * 2, 11 + i * 2);
            let body = format!("BT (page-{:02}) Tj ET", i + 1);
            pdf.push_str(&format!("{page} 0 obj\n<< /Type /Page /Parent 2 0 R /Contents {content} 0 R >>\nendobj\n"));
            pdf.push_str(&format!("{content} 0 obj\n<< /Length {} >>\nstream\n{body}\nendstream\nendobj\n", body.len()));
        }
        pdf.push_str("%%EOF");
        std::fs::write(&p, pdf).unwrap();

        let first = pdf_read(&p);
        let text = first.value["text"].as_str().unwrap();
        assert!(text.contains("page-01") && text.contains("page-20") && !text.contains("page-21"), "{text}");
        assert_eq!(first.value["pages"], 30);
        assert_eq!(first.value["pagesRead"], "1-20");
        assert!(first.value["note"].as_str().unwrap().contains("21-30"));
        let some = pdf_read_pages(&p, Some("22-23"));
        assert_eq!(some.value["text"], "page-22\npage-23");
        assert!(!pdf_read_pages(&p, Some("31")).ok);
        assert!(!pdf_read_pages(&p, Some("a-b")).ok);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_requested_page_without_text_does_not_return_the_other_pages() {
        let d = ws();
        let p = d.join("blank-page.pdf");
        let mut pdf = String::from("%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        pdf.push_str("2 0 obj\n<< /Type /Pages /Kids [10 0 R 12 0 R] /Count 2 >>\nendobj\n");
        for (page, body) in [(10, "BT (page-one) Tj ET"), (12, "q Q")] {
            let content = page + 1;
            pdf.push_str(&format!("{page} 0 obj\n<< /Type /Page /Parent 2 0 R /Contents {content} 0 R >>\nendobj\n"));
            pdf.push_str(&format!("{content} 0 obj\n<< /Length {} >>\nstream\n{body}\nendstream\nendobj\n", body.len()));
        }
        pdf.push_str("%%EOF");
        std::fs::write(&p, pdf).unwrap();

        let blank = pdf_read_pages(&p, Some("2"));
        assert!(blank.ok, "{}", blank.message);
        assert_eq!(blank.value["text"], "", "{}", blank.value);
        assert_eq!(blank.value["pagesRead"], "2-2");
        assert!(blank.value["warning"].as_str().unwrap_or("").contains("omit `pages`"), "{}", blank.value);
        assert!(blank.value.get("note").is_none(), "{}", blank.value);
        assert_eq!(pdf_read_pages(&p, Some("1")).value["text"], "page-one");
        assert_eq!(pdf_read(&p).value["text"], "page-one");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn asking_for_every_page_still_reads_text_kept_outside_the_pages() {
        let d = ws();
        let p = d.join("form.pdf");
        let mut pdf = String::from("%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        pdf.push_str("2 0 obj\n<< /Type /Pages /Kids [10 0 R] /Count 1 >>\nendobj\n");
        pdf.push_str("10 0 obj\n<< /Type /Page /Parent 2 0 R /Contents 11 0 R >>\nendobj\n");
        for (id, dict, body) in [(11, "", "/Fm0 Do"), (12, "/Subtype /Form ", "BT (form-text) Tj ET")] {
            pdf.push_str(&format!("{id} 0 obj\n<< {dict}/Length {} >>\nstream\n{body}\nendstream\nendobj\n", body.len()));
        }
        pdf.push_str("%%EOF");
        std::fs::write(&p, pdf).unwrap();

        assert_eq!(pdf_read(&p).value["text"], "form-text");
        let all = pdf_read_pages(&p, Some("1"));
        assert_eq!(all.value["text"], "form-text", "{}", all.value);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn pdf_read_warns_when_no_text_can_be_extracted() {
        let d = ws();
        let p = d.join("empty.pdf");
        std::fs::write(&p, b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%EOF").unwrap();
        let r = pdf_read(&p);
        assert!(r.ok, "{}", r.message);
        assert!(r.value["warning"].as_str().unwrap_or("").contains("no text"), "{}", r.value);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn empty_path_is_rejected_instead_of_writing_out() {
        let d = ws();
        for name in ["docx_create", "docx_read", "pdf_create", "pdf_read", "image_create", "image_read"] {
            let r = run_tool(name, &json!({ "path": "  " }), &d, None);
            assert!(!r.ok, "{name} must reject an empty path");
        }
        assert!(!d.join("out").exists(), "no stray `out` file may be created");
        let _ = std::fs::remove_dir_all(&d);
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

    /// 손으로 docx 비슷한 zip 을 지어(`zip` 크레이트로 직접) python-docx 기본 출력에 가깝게
    /// 만든다 — 평범한(속성 없는) `<w:t>`, 표 태그(`<w:tbl>`/`<w:tc>`), 그리고 흔한 썸네일 같은
    /// **이진** 엔트리를 섞는다.
    fn write_pseudo_python_docx(path: &std::path::Path, document_xml: &str, with_binary_thumbnail: bool) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::FileOptions::default();
        use std::io::Write;
        zip.start_file("[Content_Types].xml", options).unwrap();
        zip.write_all(b"<Types/>").unwrap();
        zip.start_file("word/document.xml", options).unwrap();
        zip.write_all(document_xml.as_bytes()).unwrap();
        if with_binary_thumbnail {
            zip.start_file("docProps/thumbnail.jpeg", options).unwrap();
            // 유효한 UTF-8 이 아닌 바이트(JPEG 매직 넘버 포함) — read_to_string 이 반드시 실패해야 한다.
            zip.write_all(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0xFF, 0xDB]).unwrap();
        }
        zip.finish().unwrap();
    }

    /// 전체점검 QA(2026-12-04): 썸네일(이진 엔트리)이 하나라도 있으면 `read_zip`이 그 자리에서 전체
    /// 읽기를 실패시켜, 본문(`word/document.xml`)은 멀쩩한데도 docx_read 가 통째로 에러였다.
    #[test]
    fn docx_read_tolerates_a_binary_thumbnail_entry() {
        let d = ws();
        let p = d.join("with-thumb.docx");
        let doc_xml = "<w:document><w:body><w:p><w:r><w:t>안녕 world</w:t></w:r></w:p></w:body></w:document>";
        write_pseudo_python_docx(&p, doc_xml, true);
        let r = docx_read(&p);
        assert!(r.ok, "썸네일이 있어도 읽혀야 한다: {}", r.message);
        assert_eq!(r.value["paragraphs"][0].as_str().unwrap(), "안녕 world");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 전체점검 QA(2026-12-04): python-docx 기본 출력은 꼭 필요할 때만 `xml:space="preserve"`를
    /// 붙인다 — 그 속성이 없는 평범한 `<w:t>`도 읽혀야 하고, `<w:tbl>`/`<w:tc>`/`<w:tr>` 같은
    /// 다른 "w:t"로 시작하는 태그를 엉뚱하게 잡으면 안 된다.
    #[test]
    fn docx_read_handles_plain_w_t_without_preserve_attribute_and_ignores_table_tags() {
        let d = ws();
        let p = d.join("plain.docx");
        let doc_xml = "<w:document><w:body>\
            <w:tbl><w:tr><w:tc><w:p><w:r><w:t>cell one</w:t></w:r></w:p></w:tc></w:tr></w:tbl>\
            <w:p><w:r><w:t>first run</w:t></w:r><w:r><w:t xml:space=\"preserve\"> second run </w:t></w:r></w:p>\
            <w:p><w:r><w:t/></w:r></w:p>\
            </w:body></w:document>";
        write_pseudo_python_docx(&p, doc_xml, false);
        let r = docx_read(&p);
        assert!(r.ok, "{}", r.message);
        let paras: Vec<&str> = r.value["paragraphs"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        assert_eq!(paras, vec!["cell one", "first run", " second run ", ""]);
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
        assert!(r2.value.get("lines").is_none(), "중복 필드는 싣지 않는다");
        let lines: Vec<&str> = r2.value["text"].as_str().unwrap().lines().collect();
        assert!(lines.iter().any(|l| *l == "hello"));
        assert!(lines.iter().any(|l| *l == "world"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 테스트 전용 — 표준 Adobe ASCII85 인코더(위의 `decode_ascii85`과 짝). `z` 생략은 안 쓴다
    /// (디코더 쪽 경로를 더 넓게 타게).
    fn encode_ascii85(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut chunks = data.chunks_exact(4);
        for chunk in &mut chunks {
            let value = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            let mut digits = [0u8; 5];
            let mut v = value;
            for i in (0..5).rev() {
                digits[i] = (v % 85) as u8;
                v /= 85;
            }
            out.extend(digits.iter().map(|d| d + b'!'));
        }
        let rem = chunks.remainder();
        if !rem.is_empty() {
            let mut padded = [0u8; 4];
            padded[..rem.len()].copy_from_slice(rem);
            let value = u32::from_be_bytes(padded);
            let mut digits = [0u8; 5];
            let mut v = value;
            for i in (0..5).rev() {
                digits[i] = (v % 85) as u8;
                v /= 85;
            }
            out.extend(digits.iter().take(rem.len() + 1).map(|d| d + b'!'));
        }
        out
    }

    /// 전체점검 QA(2026-12-04): reportlab 기본 출력처럼 콘텐츠 스트림이 ASCII85 로 한 번 더 감싸인
    /// 뒤 Flate 로 압축된(`/Filter [/ASCII85Decode /FlateDecode]`) PDF 는, 예전엔 ASCII85 계층을
    /// 안 풀고 바로 zlib 해제를 시도해 항상 실패 → 본문이 통째로 비었는데도 `ok:true`를 돌려줬다.
    #[test]
    fn pdf_read_decodes_ascii85_then_flate_chained_streams() {
        let d = ws();
        let p = d.join("chained.pdf");
        let content = b"BT /F1 11 Tf 72 700 Td (Hello ASCII85 chain) Tj ET";
        let compressed = zlib(content).unwrap();
        let encoded = encode_ascii85(&compressed);
        let mut encoded_with_terminator = encoded.clone();
        encoded_with_terminator.extend_from_slice(b"~>");

        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n");
        pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
        pdf.extend_from_slice(b"3 0 obj\n<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>\nendobj\n");
        pdf.extend_from_slice(
            format!("4 0 obj\n<< /Length {} /Filter [/ASCII85Decode /FlateDecode] >>\nstream\n", encoded_with_terminator.len()).as_bytes(),
        );
        pdf.extend_from_slice(&encoded_with_terminator);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");
        pdf.extend_from_slice(b"%%EOF");
        std::fs::write(&p, &pdf).unwrap();

        let r = pdf_read(&p);
        assert!(r.ok, "{}", r.message);
        let lines: Vec<&str> = r.value["text"].as_str().unwrap().lines().collect();
        assert!(
            lines.iter().any(|l| l.contains("Hello ASCII85 chain")),
            "ASCII85+Flate 체이닝된 본문을 읽어야 한다: {:?}",
            lines
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn pdf_embeds_fonts_for_korean_and_reads_back_exactly() {
        // 넣을 글꼴이 없는 환경에서는 확인할 대상이 없다.
        if crate::pdf_font::system_font_candidates().is_empty() {
            return;
        }
        let d = ws();
        let p = d.join("k.pdf");
        let lines = [
            json!("2026년 영업 실적 보고서 (Q3 SUMMARY)"),
            json!("씀씀이를 줄였고 글로벌 밀착 영업을 강화했다."),
            json!("Revenue: $1,234 / €98,000 / ₩5,000 — OK"),
        ];
        let r = pdf_create(&p, &lines);
        assert!(r.ok, "{}", r.message);
        assert!(r.value.get("unsupportedCharacters").is_none() || cfg!(not(windows)), "{}", r.value);
        let raw = std::fs::read(&p).unwrap();
        let has = |needle: &[u8]| raw.windows(needle.len()).any(|w| w == needle);
        assert!(has(b"/FontFile2"), "글꼴이 파일에 들어간다");
        assert!(has(b"/ToUnicode"));
        assert!(!has(b"UniKS"));
        assert!(raw.len() < 600 * 1024, "필요한 글자만 넣는다: {} bytes", raw.len());
        let read = pdf_read(&p);
        let got: Vec<&str> = read.value["text"].as_str().unwrap().lines().collect();
        if cfg!(windows) {
            assert_eq!(got, lines.iter().map(|l| l.as_str().unwrap()).collect::<Vec<_>>());
        }
        assert_eq!(read.value["pages"], 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn pdf_reports_missing_glyphs_and_missing_fonts() {
        let d = ws();
        let none = pdf_create_with_fonts(&d.join("n.pdf"), &[json!("한글")], Vec::new());
        assert!(!none.ok, "글꼴이 없으면 깨진 문서를 만들지 않는다");
        assert!(!d.join("n.pdf").exists());
        if !crate::pdf_font::system_font_candidates().is_empty() {
            let r = pdf_create(&d.join("m.pdf"), &[json!("가 \u{10FFFD} 나")]);
            assert!(r.ok, "{}", r.message);
            assert!(r.value["warning"].as_str().unwrap_or("").contains("?"), "{}", r.value);
            let read = pdf_read(&d.join("m.pdf"));
            assert!(read.value["text"].as_str().unwrap().contains('?'));
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn pdf_wrapping_keeps_every_line_inside_the_page() {
        let width = |c: char| if c == 'W' { 10.4 } else { 3.0 };
        let wrapped = wrap_pdf_line(&"W".repeat(120), &width);
        assert!(wrapped.iter().all(|l| l.chars().count() as f64 * 10.4 <= PDF_TEXT_WIDTH), "{wrapped:?}");
        assert_eq!(wrapped.concat().len(), 120);
        let words = wrap_pdf_line(&"alpha beta ".repeat(40), &|_| 6.0);
        assert!(words.iter().all(|l| l.split(' ').all(|w| w.is_empty() || w == "alpha" || w == "beta")), "{words:?}");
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

    /// plan_skydive P1: 공용 인코더로 뺀 뒤에도 `image_create` 출력은 예전과 바이트 단위로 같다.
    /// 아래는 리팩터 전의 조립 루프를 그대로 옮긴 기준이다.
    #[test]
    fn image_create_output_unchanged() {
        use std::io::Write;
        let d = ws();
        let p = d.join("same.png");
        let (w, h, rgb) = (7u32, 5u32, [10u8, 200, 33]);
        assert!(image_create(&p, w, h, rgb).ok);
        let mut raw = Vec::new();
        for _ in 0..h {
            raw.push(0u8);
            for _ in 0..w {
                raw.extend_from_slice(&rgb);
            }
        }
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(&raw).unwrap();
        let idat = enc.finish().unwrap();
        let mut expected = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        expected.extend_from_slice(&png_chunk(b"IHDR", &png_ihdr(w, h)));
        expected.extend_from_slice(&png_chunk(b"IDAT", &idat));
        expected.extend_from_slice(&png_chunk(b"IEND", &[]));
        assert_eq!(std::fs::read(&p).unwrap(), expected);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// `Sub` 필터로 만든 PNG 의 IDAT 를 풀어 필터를 되돌리면 원래 픽셀이 나온다.
    #[test]
    fn encode_png_rgb_sub_filter_round_trips() {
        use std::io::Read;
        let (w, h) = (5u32, 3u32);
        let rgb: Vec<u8> = (0..(w * h * 3)).map(|i| (i * 37 % 251) as u8).collect();
        let png = encode_png_rgb(w, h, &rgb, PngFilter::Sub, flate2::Compression::fast()).unwrap();
        // IDAT 청크를 찾아 zlib 을 푼다.
        let mut pos = 8;
        let mut idat = Vec::new();
        while pos + 8 <= png.len() {
            let len = u32::from_be_bytes([png[pos], png[pos + 1], png[pos + 2], png[pos + 3]]) as usize;
            if &png[pos + 4..pos + 8] == b"IDAT" {
                idat.extend_from_slice(&png[pos + 8..pos + 8 + len]);
            }
            pos += 12 + len;
        }
        let mut raw = Vec::new();
        flate2::read::ZlibDecoder::new(&idat[..]).read_to_end(&mut raw).unwrap();
        let row = w as usize * 3;
        assert_eq!(raw.len(), (row + 1) * h as usize);
        let mut back = Vec::new();
        for line in raw.chunks_exact(row + 1) {
            assert_eq!(line[0], 1, "Sub filter byte");
            let mut out: Vec<u8> = Vec::with_capacity(row);
            for (i, &b) in line[1..].iter().enumerate() {
                let left = if i >= 3 { out[i - 3] } else { 0 };
                out.push(b.wrapping_add(left));
            }
            back.extend_from_slice(&out);
        }
        assert_eq!(back, rgb);
    }

    #[test]
    fn encode_png_rgb_rejects_wrong_buffer_size() {
        assert!(encode_png_rgb(2, 2, &[0u8; 5], PngFilter::None, flate2::Compression::fast()).is_err());
        assert!(encode_png_rgb(0, 2, &[], PngFilter::None, flate2::Compression::fast()).is_err());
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
        let calls = calls.lock().unwrap_or_else(|e| e.into_inner());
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

    /// B-3: n=0 도 요청에는 최소 1장으로 나간다.
    #[test]
    fn image_generate_zero_count_is_sent_as_one() {
        let calls = Calls::default();
        let fetcher: crate::integrations::IntegrationFetcher =
            RecordingFetcher::new(&calls, 200, r#"{"data":[{"b64_json":"AAA="}]}"#);
        let r = image_generate_with("a cat", "dall-e-3", None, 0, Some(&fetcher), Some("http://127.0.0.1:9999/v1"));
        assert!(r.ok, "{}", r.message);
        let calls = calls.lock().unwrap_or_else(|e| e.into_inner());
        let sent: Value = serde_json::from_str(&calls[0].1).unwrap();
        assert_eq!(sent["n"], 1);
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
        assert!(calls.lock().unwrap_or_else(|e| e.into_inner()).is_empty(), "요청이 나가면 안 된다");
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
            self.calls.lock().unwrap_or_else(|e| e.into_inner()).push((url.into(), String::new()));
            Ok((self.status, self.response.clone()))
        }
        fn post(&self, url: &str, body: &str, _bearer: &str) -> Result<(u16, String), String> {
            self.calls.lock().unwrap_or_else(|e| e.into_inner()).push((url.into(), body.into()));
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
        // AG-04: 만든 이미지를 저장하지 못하는 도구는 지원하지 않는다고 답하고 요청도 내보내지 않는다.
        let r = run_tool("image_generate", &input, &d, Some(&fetcher));
        assert!(!r.ok);
        assert!(r.message.contains("IMAGE_CAPABILITY_NOT_SUPPORTED"), "{}", r.message);
        assert!(calls.lock().unwrap_or_else(|e| e.into_inner()).is_empty(), "요청이 나가면 안 된다");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn pdf_create_korean_paginates_and_pdf_read_rejects_non_pdf() {
        let d = ws();
        let pdf = d.join("multi-korean.pdf");
        let lines: Vec<Value> = (1..=65)
            .map(|i| Value::String(format!("제 {i} 줄 — 한국어 보고서 테스트 문장입니다. 한글과 English 12345 혼합.")))
            .collect();
        let r = pdf_create(&pdf, &lines);
        assert!(r.ok, "pdf_create failed: {}", r.message);
        let read_r = pdf_read(&pdf);
        assert!(read_r.ok, "pdf_read failed: {}", read_r.message);
        let pages = read_r.value["pages"].as_u64().unwrap_or(0);
        assert!(pages >= 2, "expected multi-page PDF, got {pages}");
        let txt = read_r.value["text"].as_str().unwrap_or("");
        assert!(txt.contains("한국어 보고서"), "decoded Korean missing: {txt}");

        let fake_pdf = d.join("fake.pdf");
        std::fs::write(&fake_pdf, "plain text renamed to pdf").unwrap();
        let bad = pdf_read(&fake_pdf);
        assert!(!bad.ok, "non-PDF must be rejected");
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod pdf_length_tests {
    use super::*;

    /// Y-02: `/Length` 가 `usize::MAX` 라도 덧셈이 넘치지 않고(release 에서 되감겨 슬라이스가 깨지던 것) 끝 표시로 폴백한다.
    #[test]
    fn huge_declared_length_falls_back_to_endstream_without_panicking() {
        let pdf = b"1 0 obj\n<< /Length 18446744073709551615 >>\nstream\nabc\nendstream\nendobj\n";
        let objects = pdf_objects(pdf);
        assert_eq!(objects.len(), 1);
        assert_eq!(objects[0].stream.as_deref(), Some(&b"abc\n"[..]));
    }
}

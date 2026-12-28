//! 문서 도구(PDF·Word·PowerPoint·Excel)가 값을 바꾸거나 빠뜨리지 않는지 — 공개 함수만 부른다.
//!
//! 입력 파일은 여기서 바이트·XML 로 직접 짠다(이 저장소의 쓰기 함수에 기대지 않는다).

use std::io::Write;
use std::path::PathBuf;

use connect_engine::cowork::{docx_create, docx_read, pdf_create, pdf_read};
use connect_engine::office::{excel_create, excel_edit_cells, excel_read, ppt_create, ppt_read_text};
use serde_json::{json, Value};

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("connect-documents-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("temp folder");
        Folder(dir)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.file(name);
        std::fs::write(&path, bytes).expect("write");
        path
    }

    fn zip(&self, name: &str, parts: &[(&str, &str)]) -> PathBuf {
        let path = self.file(name);
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).expect("create"));
        for (part, content) in parts {
            zip.start_file(*part, zip::write::FileOptions::default()).expect("entry");
            zip.write_all(content.as_bytes()).expect("content");
        }
        zip.finish().expect("finish");
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// ---------------------------------------------------------------- PDF 짜기

fn flate(data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).expect("deflate");
    encoder.finish().expect("deflate")
}

fn stream(dictionary: &str, data: &[u8]) -> Vec<u8> {
    let mut out = format!("<< {dictionary} /Length {} >>\nstream\n", data.len()).into_bytes();
    out.extend_from_slice(data);
    out.extend_from_slice(b"\nendstream");
    out
}

fn packed(dictionary: &str, data: &[u8]) -> Vec<u8> {
    stream(&format!("{dictionary} /Filter /FlateDecode"), &flate(data))
}

/// 객체 스트림 — 요즘 저장 프로그램은 글꼴·쪽 객체를 여기에 눌러 담는다.
fn object_stream(members: &[(u32, String)]) -> Vec<u8> {
    let (mut index, mut bodies) = (String::new(), String::new());
    for (id, body) in members {
        index.push_str(&format!("{id} {} ", bodies.len()));
        bodies.push_str(body);
        bodies.push('\n');
    }
    packed(
        &format!("/Type /ObjStm /N {} /First {}", members.len(), index.len()),
        format!("{index}{bodies}").as_bytes(),
    )
}

fn pdf(objects: &[(u32, Vec<u8>)], trailer: &str) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    for (id, body) in objects {
        out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    out.extend_from_slice(format!("trailer\n<< /Root 1 0 R {trailer} >>\n%%EOF").as_bytes());
    out
}

fn cmap(pairs: &[(u16, char)]) -> Vec<u8> {
    let rows: String = pairs.iter().map(|(code, c)| format!("<{code:04X}> <{:04X}>\n", *c as u32)).collect();
    format!("begincmap 1 begincodespacerange <0000> <FFFF> endcodespacerange {} beginbfchar\n{rows}endbfchar endcmap", pairs.len()).into_bytes()
}

fn glyph_font(to_unicode: Option<u32>) -> String {
    let map = to_unicode.map(|id| format!("/ToUnicode {id} 0 R")).unwrap_or_default();
    format!("<< /Type /Font /Subtype /Type0 /BaseFont /F /Encoding /Identity-H /DescendantFonts [<< /Type /Font /Subtype /CIDFontType2 /BaseFont /F >>] {map} >>")
}

fn page(font: u32, content: u32) -> String {
    format!("<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 {font} 0 R >> >> /Contents {content} 0 R >>")
}

/// 두 쪽이 같은 이름(`/F1`)으로 서로 다른 글꼴을 쓰고, 문서 객체는 모두 객체 스트림 안에 있다.
fn packed_two_pages() -> Vec<u8> {
    let members = [
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_string()),
        (3, page(5, 8)),
        (4, page(6, 9)),
        (5, glyph_font(Some(11))),
        (6, glyph_font(Some(12))),
    ];
    pdf(
        &[
            (10, object_stream(&members)),
            (8, packed("", b"BT /F1 12 Tf 72 700 Td <00010002> Tj ET")),
            (9, packed("", b"BT /F1 12 Tf 72 700 Td <00010002> Tj ET")),
            (11, packed("", &cmap(&[(1, '매'), (2, '출')]))),
            (12, packed("", &cmap(&[(1, '합'), (2, '계')]))),
        ],
        "",
    )
}

fn text_of(value: &Value) -> &str {
    value["text"].as_str().unwrap_or("")
}

#[test]
fn pdf_objects_packed_in_object_streams_are_read_and_pages_are_counted() {
    let folder = Folder::new();
    let read = pdf_read(&folder.write("packed.pdf", &packed_two_pages()));
    assert!(read.ok, "{}", read.message);
    assert_eq!(read.value["pages"], 2);
    // 같은 이름의 글꼴이라도 쪽마다 제 글자표를 쓴다.
    assert_eq!(text_of(&read.value), "매출\n합계");
    assert!(read.value.get("warning").is_none(), "{}", read.value);
}

#[test]
fn pdf_characters_that_cannot_be_mapped_are_counted_and_never_become_digits() {
    let folder = Folder::new();
    // 코드 0x0031·0x0032 는 유니코드로 읽으면 "12" 다 — 글자표가 없으면 그것은 숫자가 아니라 모르는 글자다.
    let file = pdf(
        &[
            (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
            (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec()),
            (3, page(5, 8).into_bytes()),
            (5, glyph_font(None).into_bytes()),
            (8, stream("", b"BT /F1 12 Tf 72 700 Td <00310032> Tj ET")),
        ],
        "",
    );
    let read = pdf_read(&folder.write("nomap.pdf", &file));
    assert!(read.ok, "{}", read.message);
    assert_eq!(text_of(&read.value), "\u{fffd}\u{fffd}");
    assert!(read.value["warning"].as_str().unwrap_or("").contains('2'), "{}", read.value);
    assert!(read.value["attention"].is_string(), "the model is told as well: {}", read.value);
}

#[test]
fn pdf_line_operators_arrays_and_form_objects_are_read() {
    let folder = Folder::new();
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";
    let content = b"BT /F1 12 Tf 14 TL 72 700 Td (one) Tj (two) ' 1 2 (three) \" T* [(fo) -20 (ur) -600 (five)] TJ ET /Fm1 Do";
    let file = pdf(
        &[
            (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
            (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec()),
            (3, b"<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /Fm1 7 0 R >> >> /Contents 8 0 R >>".to_vec()),
            (5, font.as_bytes().to_vec()),
            (7, packed("/Type /XObject /Subtype /Form /BBox [0 0 600 800] /Resources << /Font << /F1 5 0 R >> >>", b"BT /F1 12 Tf 72 300 Td (inside a form 1,234) Tj ET")),
            (8, packed("", content)),
        ],
        "",
    );
    let read = pdf_read(&folder.write("ops.pdf", &file));
    assert!(read.ok, "{}", read.message);
    assert_eq!(text_of(&read.value), "one\ntwo\nthree\nfour five\ninside a form 1,234");
}

#[test]
fn an_encrypted_pdf_is_refused_with_the_reason() {
    let folder = Folder::new();
    let file = pdf(&[(1, b"<< /Type /Catalog >>".to_vec()), (9, b"<< /Filter /Standard >>".to_vec())], "/Encrypt 9 0 R");
    let read = pdf_read(&folder.write("locked.pdf", &file));
    assert!(!read.ok, "{}", read.value);
    assert!(read.message.contains("encrypted") || read.message.contains("암호"), "{}", read.message);
}

// ---------------------------------------------------------------- PDF: 좁은 글자 · 상한 · 글꼴

/// 쪽 하나 — 객체 5 번이 `/F1`, 8 번이 내용.
fn one_page(font: &str, content: &str, mut extra: Vec<(u32, Vec<u8>)>) -> Vec<u8> {
    let mut objects = vec![
        (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
        (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec()),
        (3, page(5, 8).into_bytes()),
        (5, font.as_bytes().to_vec()),
        (8, stream("", content.as_bytes())),
    ];
    objects.append(&mut extra);
    pdf(&objects, "")
}

const HELVETICA: &str = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";

fn warning_of(value: &Value) -> &str {
    value["warning"].as_str().unwrap_or("")
}

fn cut_short(value: &Value) -> bool {
    warning_of(value).contains("일부만") || warning_of(value).contains("only part")
}

#[test]
fn narrow_letters_that_follow_each_other_are_not_taken_for_fake_bold() {
    let folder = Folder::new();
    let each = |text: &str| text.chars().map(|c| format!("({c}) Tj ")).collect::<String>();
    // 글자마다 따로 찍는다. `l` · `i` 의 너비(0.222)와 장평을 줄인 `1` 은 글자 크기의 1/4 보다 좁다.
    let content = format!(
        "BT /F1 12 Tf 72 700 Td {} ET BT 40 Tz 72 680 Td {} ET \
         BT 100 Tz 72 660 Td (Total 100) Tj ET BT 72.3 660 Td (Total 100) Tj ET \
         BT 72 640 Td (l) Tj ET BT 72.25 640 Td (l) Tj ET",
        each("fill all ii"),
        each("1100 11,111"),
    );
    let read = pdf_read(&folder.write("narrow.pdf", &one_page(HELVETICA, &content, Vec::new())));
    assert!(read.ok, "{}", read.message);
    // 마지막 두 줄은 실제로 두 번 그려 굵게 한 것 — 한 번만 남는다.
    assert_eq!(text_of(&read.value), "fill all ii\n1100 11,111\nTotal 100\nl");

    // 장평을 줄인 한글도 같다.
    let file = one_page(&glyph_font(Some(11)), "BT /F1 12 Tf 20 Tz 72 700 Td <0001> Tj <0001> Tj ET", vec![(11, stream("", &cmap(&[(1, '하')])))]);
    assert_eq!(text_of(&pdf_read(&folder.write("korean.pdf", &file)).value), "하하");
}

#[test]
fn a_small_file_cannot_make_the_reader_allocate_without_end() {
    let folder = Folder::new();
    // 수천 개의 번호가 객체 스트림 안의 배열 하나를 함께 가리킨다.
    let array = format!("[{}]", "0 ".repeat(2_000));
    let index: String = (100..4_100).map(|id| format!("{id} 0 ")).collect();
    let packs = packed(&format!("/Type /ObjStm /N 4000 /First {}", index.len()), format!("{index}{array}").as_bytes());
    let file = one_page(HELVETICA, "BT /F1 12 Tf 72 700 Td (hi) Tj ET", vec![(10, packs)]);
    // 아무도 쓰지 않는 객체는 해석하지 않는다.
    let read = pdf_read(&folder.write("shared.pdf", &file));
    assert!(read.ok, "{}", read.message);
    assert_eq!(text_of(&read.value), "hi");
    assert!(warning_of(&read.value).is_empty(), "{}", read.value);

    // 짧은 `bfrange` 의 긴 대상이 코드 수만큼 늘어나지 않는다.
    let long = format!("1 beginbfrange <0000> <FFFF> <{}> endbfrange", "0041".repeat(2_000));
    let file = one_page(&glyph_font(Some(11)), "BT /F1 12 Tf 72 700 Td <0001> Tj ET", vec![(11, packed("", long.as_bytes()))]);
    let read = pdf_read(&folder.write("target.pdf", &file));
    assert!(read.ok, "{}", read.message);
    assert!(text_of(&read.value).chars().count() <= 32, "{}", text_of(&read.value).len());
}

#[test]
fn a_file_that_would_take_forever_stops_and_says_so() {
    let folder = Folder::new();
    // 닫히지 않은 객체가 이어지면 객체마다 파일 끝까지 읽는다.
    let file = format!("%PDF-1.7\n{}", "1 0 obj [ (x) (".repeat(16_000));
    let started = std::time::Instant::now();
    // 끝까지 훑지 못하면 뒤의 수정본을 놓칠 수 있어 아무것도 내지 않는다.
    let read = pdf_read(&folder.write("endless.pdf", file.as_bytes()));
    assert!(!read.ok, "{}", read.value);
    assert!(started.elapsed().as_secs() < 60, "{:?}", started.elapsed());

    // 쪽에 바로 적은 글꼴 사전을 `Tf` 마다 다시 해석하지 않는다.
    let font = "<< /Type /Font /Subtype /Type0 /BaseFont /F /Encoding /Identity-H /ToUnicode 11 0 R >>";
    let content = format!("BT {} 72 700 Td <0041> Tj ET", "/F1 12 Tf ".repeat(2_000));
    let file = pdf(
        &[
            (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
            (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec()),
            (3, format!("<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 {font} >> >> /Contents 8 0 R >>").into_bytes()),
            (8, packed("", content.as_bytes())),
            (11, packed("", b"1 beginbfrange <0000> <FFFF> <0000> endbfrange")),
        ],
        "",
    );
    let started = std::time::Instant::now();
    let read = pdf_read(&folder.write("inline.pdf", &file));
    assert!(read.ok, "{}", read.message);
    assert_eq!(text_of(&read.value), "A");
    assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
}

#[test]
fn absurd_glyph_numbers_do_not_overflow() {
    let folder = Folder::new();
    let wide = "<< /Type /Font /Subtype /Type0 /BaseFont /F /Encoding /Identity-H /ToUnicode 11 0 R /DescendantFonts [<< /W [4294967295 [1 2 3]] >>] >>";
    let simple = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /FirstChar 4294967295 /Widths [500 500 500] /Encoding << /Differences [4294967295 /a /b] >> >>";
    for (name, font, shown) in [("wide.pdf", wide, "<0001>"), ("first.pdf", simple, "(x)")] {
        let file = one_page(font, &format!("BT /F1 12 Tf 72 700 Td {shown} Tj ET"), vec![(11, stream("", &cmap(&[(1, 'x')])))]);
        let read = pdf_read(&folder.write(name, &file));
        assert!(read.ok, "{name}: {}", read.message);
        assert_eq!(text_of(&read.value), "x", "{name}");
    }
}

#[test]
fn a_subset_type1_font_without_an_encoding_is_read_by_its_own_table() {
    let folder = Folder::new();
    // pdfTeX 가 넣는 모양 — 코드 배정은 글꼴 파일의 평문 부분에만 있다.
    let program = "%!PS-AdobeFont-1.0\n/FontName /ABCDEF+CMR10 def\n/Encoding 256 array\n0 1 255 {1 index exch /.notdef put} for\n\
                   dup 1 /T put\ndup 2 /o put\ndup 3 /one put\ndup 11 /fi put\nreadonly def\ncurrentdict end\ncurrentfile eexec\n\u{1}\u{2}";
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+CMR10 /FontDescriptor 6 0 R >>";
    let descriptor = |file: &str| format!("<< /Type /FontDescriptor /Flags 4 {file} >>").into_bytes();
    let file = one_page(
        font,
        "BT /F1 12 Tf 72 700 Td (\\001\\002\\003\\013) Tj ET",
        vec![(6, descriptor("/FontFile 7 0 R")), (7, packed("", program.as_bytes()))],
    );
    let read = pdf_read(&folder.write("tex.pdf", &file));
    assert!(read.ok, "{}", read.message);
    assert_eq!(text_of(&read.value), "To1fi");
    assert!(read.value.get("warning").is_none(), "{}", read.value);

    // 글꼴 파일이 없으면 ASCII 로 읽되 짐작했다고 알린다.
    let file = one_page(font, "BT /F1 12 Tf 72 700 Td (Total 123) Tj ET", vec![(6, descriptor(""))]);
    let read = pdf_read(&folder.write("bare.pdf", &file));
    assert_eq!(text_of(&read.value), "Total 123", "{}", read.value);
    assert!(!warning_of(&read.value).is_empty(), "{}", read.value);
}

#[test]
fn a_large_tagged_pdf_is_read_whole_including_its_last_revision() {
    let folder = Folder::new();
    // Edge · Word 가 만드는 큰 표 보고서: 읽지 않는 구조 객체가 글꼴보다 앞에 수십만 개 있다.
    let element = format!("<< /Type /StructElem /S /TD /K [{}] >>", "0 ".repeat(100));
    let mut objects: Vec<(u32, Vec<u8>)> = vec![
        (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
        (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec()),
    ];
    objects.extend((100..30_100).map(|id| (id, element.clone().into_bytes())));
    // Word 는 그것을 객체 스트림에 눌러 담는다.
    let members: Vec<(u32, String)> = (40_000..60_000).map(|id| (id, element.clone())).collect();
    objects.push((9, object_stream(&members)));
    objects.push((3, page(5, 8).into_bytes()));
    objects.push((5, HELVETICA.as_bytes().to_vec()));
    objects.push((8, stream("", b"BT /F1 12 Tf 72 700 Td (Total due: 100) Tj ET")));
    let mut file = pdf(&objects, "");
    // 덧붙인 수정본.
    file.extend_from_slice(b"\n8 0 obj\n");
    file.extend_from_slice(&stream("", b"BT /F1 12 Tf 72 700 Td (Total due: 999) Tj ET"));
    file.extend_from_slice(b"\nendobj\ntrailer\n<< /Root 1 0 R >>\n%%EOF");
    let read = pdf_read(&folder.write("tagged.pdf", &file));
    assert!(read.ok, "{}", read.message);
    assert_eq!(text_of(&read.value), "Total due: 999", "{}", read.value);
    assert!(read.value.get("warning").is_none(), "{}", read.value);
}

#[test]
fn a_page_read_after_a_limit_is_reported_as_not_read() {
    let folder = Folder::new();
    // 첫 쪽의 주석 수천 개가 저마다 큰 배열이다 — 해석할 값의 몫이 여기서 다한다.
    let array = format!("[{}]", "0 ".repeat(2_000));
    let index: String = (100..4_100).map(|id| format!("{id} 0 ")).collect();
    let packs = packed(&format!("/Type /ObjStm /N 4000 /First {}", index.len()), format!("{index}{array}").as_bytes());
    let annots: String = (100..4_100).map(|id| format!("{id} 0 R ")).collect();
    let file = pdf(
        &[
            (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
            (2, b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec()),
            (3, format!("<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 5 0 R >> >> /Contents 8 0 R /Annots [{annots}] >>").into_bytes()),
            (4, page(6, 9).into_bytes()),
            (5, HELVETICA.as_bytes().to_vec()),
            (6, HELVETICA.as_bytes().to_vec()),
            (8, stream("", b"BT /F1 12 Tf 72 700 Td (first 111) Tj ET")),
            (9, stream("", b"BT /F1 12 Tf 72 700 Td (second 222) Tj ET")),
            (10, packs),
        ],
        "",
    );
    let path = folder.write("limit.pdf", &file);
    let read = pdf_read(&path);
    assert!(read.ok, "{}", read.message);
    assert_eq!(text_of(&read.value), "", "{}", read.value);
    let warning = warning_of(&read.value);
    assert!(warning.contains("1-2") && warning.contains("`pages`"), "{warning}");
    assert!(!warning.contains('\u{fffd}') && !warning.contains("스캔") && !warning.contains("scanned"), "{warning}");

    // 그 쪽만 달라고 하면 읽는다.
    let read = connect_engine::cowork::pdf_read_pages(&path, Some("2"));
    assert_eq!(text_of(&read.value), "second 222", "{}", read.value);
}

#[test]
fn a_subset_cff_font_without_an_encoding_is_not_guessed() {
    let folder = Folder::new();
    // CFF 의 제 배정은 읽지 않는다 — 코드 `0` 이 글자 `T` 일 수 있어 짐작하면 다른 숫자가 된다.
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+Custom /FontDescriptor 6 0 R >>";
    let file = one_page(
        font,
        "BT /F1 12 Tf 72 700 Td (01234) Tj ET",
        vec![
            (6, b"<< /Type /FontDescriptor /Flags 4 /FontFile3 7 0 R >>".to_vec()),
            (7, packed("/Subtype /Type1C", b"\x01\x00\x04\x01")),
        ],
    );
    let read = pdf_read(&folder.write("cff.pdf", &file));
    assert!(read.ok, "{}", read.message);
    assert_eq!(text_of(&read.value), "\u{fffd}".repeat(5), "{}", read.value);
    assert!(!warning_of(&read.value).is_empty(), "{}", read.value);
}

// ---------------------------------------------------------------- Word · PowerPoint

fn run(text: &str) -> String {
    format!("<w:r><w:t xml:space=\"preserve\">{text}</w:t></w:r>")
}

fn cell(properties: &str, text: &str) -> String {
    format!("<w:tc><w:tcPr>{properties}</w:tcPr><w:p>{}</w:p></w:tc>", if text.is_empty() { String::new() } else { run(text) })
}

#[test]
fn word_tables_keep_rows_and_empty_cells_and_runs_of_a_paragraph_are_one_string() {
    let folder = Folder::new();
    let body = format!(
        "<w:p>{}{}{}</w:p><w:tbl><w:tr>{}{}{}</w:tr><w:tr>{}{}{}</w:tr><w:tr>{}{}</w:tr></w:tbl>",
        run("매출 1,2"),
        run("34,567"),
        run("원"),
        cell("", "지역"),
        cell("", "1분기"),
        cell("", "2분기"),
        cell("", "서울"),
        cell("", ""),
        cell("", "200"),
        cell("", "합계"),
        cell("<w:gridSpan w:val=\"2\"/>", "500"),
    );
    let path = folder.zip(
        "table.docx",
        &[
            ("word/document.xml", &format!("<w:document><w:body>{body}</w:body></w:document>")),
            ("word/header1.xml", &format!("<w:hdr><w:p>{}</w:p></w:hdr>", run("대외비"))),
        ],
    );
    let read = docx_read(&path);
    assert!(read.ok, "{}", read.message);
    let paragraphs: Vec<&str> = read.value["paragraphs"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert_eq!(paragraphs, ["매출 1,234,567원", "| 지역 | 1분기 | 2분기 |", "| 서울 |  | 200 |", "| 합계 | 500 | << |"], "{}", read.value);
    assert_eq!(read.value["headers"], json!(["대외비"]));
}

#[test]
fn line_breaks_and_tabs_written_to_word_are_real_breaks() {
    let folder = Folder::new();
    let path = folder.file("breaks.docx");
    let made = docx_create(&path, &[json!("첫 줄\r\n둘째\t줄")]);
    assert!(made.ok, "{}", made.message);
    let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let mut xml = String::new();
    std::io::Read::read_to_string(&mut archive.by_name("word/document.xml").unwrap(), &mut xml).unwrap();
    assert!(xml.contains("첫 줄</w:t><w:br/>") && xml.contains("<w:tab/>"), "{xml}");
    assert_eq!(docx_read(&path).value["paragraphs"], json!(["첫 줄\n둘째\t줄"]));
}

#[test]
fn slide_tables_keep_empty_cells_and_a_missing_slide_number_is_an_error() {
    let folder = Folder::new();
    let cell = |t: &str| {
        let run = if t.is_empty() { String::new() } else { format!("<a:r><a:t>{t}</a:t></a:r>") };
        format!("<a:tc><a:txBody><a:p>{run}</a:p></a:txBody></a:tc>")
    };
    let slide = format!(
        "<p:sld><p:cSld><p:spTree><p:graphicFrame><a:graphic><a:graphicData><a:tbl><a:tr>{}{}{}</a:tr><a:tr>{}{}{}</a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame></p:spTree></p:cSld></p:sld>",
        cell("지역"), cell("1분기"), cell("2분기"), cell("서울"), cell(""), cell("200"),
    );
    let path = folder.zip(
        "table.pptx",
        &[
            ("ppt/presentation.xml", "<p:presentation><p:sldIdLst><p:sldId id=\"256\" r:id=\"rId1\"/></p:sldIdLst></p:presentation>"),
            ("ppt/_rels/presentation.xml.rels", "<Relationships><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide\" Target=\"slides/slide1.xml\"/></Relationships>"),
            ("ppt/slides/slide1.xml", &slide),
        ],
    );
    let read = ppt_read_text(&path, Some(1));
    assert!(read.ok, "{}", read.message);
    assert_eq!(read.value["slides"][0]["text"], "| 지역 | 1분기 | 2분기 |\n| 서울 |  | 200 |");
    let missing = ppt_read_text(&path, Some(9));
    assert!(!missing.ok && missing.message.contains("1 slide"), "{} {}", missing.message, missing.value);
}

#[test]
fn content_that_does_not_fit_a_slide_goes_to_numbered_slides() {
    let folder = Folder::new();
    let path = folder.file("long.pptx");
    let bullets: Vec<String> = (1..=14).map(|i| format!("항목 {i}")).collect();
    let made = ppt_create(&path, &json!([{ "title": "목록", "bullets": bullets }, { "title": 2026, "bullets": [1, true] }]));
    assert!(made.ok, "{}", made.message);
    let slides = made.value["slides"].as_u64().unwrap();
    assert!(slides >= 3, "{}", made.value);
    assert_eq!(made.value["split"][0]["slide"], 1, "{}", made.value);
    let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    for index in 1..=slides {
        let mut xml = String::new();
        std::io::Read::read_to_string(&mut archive.by_name(&format!("ppt/slides/slide{index}.xml")).unwrap(), &mut xml).unwrap();
        // 모양의 아래 끝이 슬라이드(6858000) 안이어야 한다.
        for part in xml.split("<a:off ").skip(2) {
            let number = |key: &str| part.split(key).nth(1).and_then(|s| s.split('"').next()).and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
            assert!(number(" y=\"") + number("cy=\"") <= 6_858_000 || number("y=\"") + number("cy=\"") <= 6_858_000, "slide {index}: {part}");
        }
    }
    let read = ppt_read_text(&path, None).value;
    let all = read["slides"].as_array().unwrap().iter().map(|s| s["text"].as_str().unwrap()).collect::<Vec<_>>().join("\n");
    assert!(all.contains("목록 (2/") && all.contains("항목 14") && all.contains("2026\n1\ntrue"), "{all}");
}

// ---------------------------------------------------------------- Excel

/// 저장된 숫자와 표시 형식을 지닌 통합 문서. `styles[i]` 의 번호가 칸의 `s` 다.
fn workbook(folder: &Folder, name: &str, cells: &str, workbook_extra: &str) -> PathBuf {
    let styles = "<styleSheet><numFmts count=\"3\"><numFmt numFmtId=\"164\" formatCode=\"yyyy&quot;년&quot; m&quot;월&quot; d&quot;일&quot;\"/><numFmt numFmtId=\"165\" formatCode=\"00000\"/><numFmt numFmtId=\"166\" formatCode=\"#,##0.00\"/></numFmts>\
        <cellStyleXfs count=\"1\"><xf/></cellStyleXfs><cellXfs count=\"9\"><xf numFmtId=\"0\"/><xf numFmtId=\"14\"/><xf numFmtId=\"20\"/><xf numFmtId=\"22\"/><xf numFmtId=\"164\"/><xf numFmtId=\"165\"/><xf numFmtId=\"46\"/><xf numFmtId=\"31\"/><xf numFmtId=\"166\"/></cellXfs></styleSheet>";
    folder.zip(
        name,
        &[
            ("[Content_Types].xml", "<Types></Types>"),
            ("xl/workbook.xml", &format!("<workbook xmlns:r=\"r\">{workbook_extra}<sheets><sheet name=\"Data\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>")),
            ("xl/_rels/workbook.xml.rels", "<Relationships><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet1.xml\"/></Relationships>"),
            ("xl/styles.xml", styles),
            ("xl/worksheets/sheet1.xml", &format!("<worksheet><sheetData>{cells}</sheetData></worksheet>")),
        ],
    )
}

fn value_at<'a>(read: &'a Value, reference: &str) -> &'a Value {
    read["cells"].as_array().unwrap().iter().find(|c| c["ref"] == reference).unwrap_or(&Value::Null)
}

#[test]
fn excel_dates_times_durations_and_padded_numbers_are_read_as_shown() {
    let folder = Folder::new();
    let row: String = [
        ("A1", 1, "46383"),
        ("B1", 2, "0.5729166666666666"),
        ("C1", 3, "46383.57326388889"),
        ("D1", 4, "46082"),
        ("E1", 5, "42"),
        ("F1", 6, "1.5"),
        ("G1", 7, "46383"),
        ("H1", 8, "1234567.5"),
        ("I1", 1, "60"),
    ]
    .iter()
    .map(|(r, s, v)| format!("<c r=\"{r}\" s=\"{s}\"><v>{v}</v></c>"))
    .collect();
    let path = workbook(&folder, "formats.xlsx", &format!("<row r=\"1\">{row}</row>"), "");
    let read = excel_read(&path, "Data", "");
    assert!(read.ok, "{}", read.message);
    for (reference, shown) in [
        ("A1", "2026-12-27"),
        ("B1", "13:45"),
        ("C1", "2026-12-27 13:45:30"),
        ("D1", "2026-03-01"),
        ("E1", "00042"),
        ("F1", "36:00:00"),
        ("G1", "2026-12-27"),
        ("H1", "1234567.5"),
        ("I1", "1900-02-29"),
    ] {
        assert_eq!(value_at(&read.value, reference)["value"], shown, "{reference}: {}", read.value);
    }
    // 바꿔 보여 준 값에는 저장된 수가 함께 있다.
    assert_eq!(value_at(&read.value, "A1")["raw"], "46383", "{}", read.value);
    assert_eq!(value_at(&read.value, "F1")["raw"], "1.5", "{}", read.value);
    assert!(value_at(&read.value, "H1").get("raw").is_none(), "{}", read.value);
    // 1904 날짜 체계는 같은 숫자가 4년 뒤의 날이다.
    let path = workbook(&folder, "mac.xlsx", "<row r=\"1\"><c r=\"A1\" s=\"1\"><v>44921</v></c></row>", "<workbookPr date1904=\"1\"/>");
    assert_eq!(value_at(&excel_read(&path, "", "").value, "A1")["value"], "2026-12-27");
}

#[test]
fn a_formula_changed_by_us_is_not_shown_with_its_old_result() {
    let folder = Folder::new();
    let cells = "<row r=\"1\"><c r=\"A1\"><v>100</v></c><c r=\"B1\"><f>A1*2</f><v>200</v></c></row>";
    let path = workbook(&folder, "sum.xlsx", cells, "");
    // Excel 이 저장한 그대로면 저장된 결과를 준다.
    assert_eq!(value_at(&excel_read(&path, "", "").value, "B1")["value"], "200");
    let edited = excel_edit_cells(&path, "Data", &json!([{ "cell": "A1", "value": 5000 }]));
    assert!(edited.ok, "{}", edited.message);
    let read = excel_read(&path, "", "");
    let formula = value_at(&read.value, "B1");
    assert_eq!(formula["formula"], "=A1*2", "{}", read.value);
    assert!(formula.get("value").is_none() && formula["calculated"] == false, "{}", read.value);
    assert!(read.value["note"].as_str().unwrap_or("").contains("calculated"), "{}", read.value);
    assert_eq!(value_at(&read.value, "A1")["value"], "5000");

    // 새로 만든 통합 문서의 수식도 같다.
    let made = folder.file("made.xlsx");
    assert!(excel_create(&made, &json!([{ "name": "S", "rows": [[1, "=A1+1"]] }])).ok);
    let formula = value_at(&excel_read(&made, "", "").value, "B1").clone();
    assert!(formula.get("value").is_none() && formula["calculated"] == false, "{formula}");
}

#[test]
fn dates_and_times_can_be_written_and_keep_their_format_through_an_edit() {
    let folder = Folder::new();
    let path = folder.file("dates.xlsx");
    let made = excel_create(&path, &json!([{ "name": "S", "rows": [[{ "type": "date", "value": "2026-12-27" }, { "type": "time", "value": "13:45" }]] }]));
    assert!(made.ok, "{}", made.message);
    let edited = excel_edit_cells(&path, "S", &json!([{ "cell": "C1", "type": "datetime", "value": "2027-01-05 09:05:07" }]));
    assert!(edited.ok, "{}", edited.message);
    let read = excel_read(&path, "s", "").value;
    assert_eq!(value_at(&read, "A1")["value"], "2026-12-27", "{read}");
    assert_eq!(value_at(&read, "B1")["value"], "13:45", "{read}");
    assert_eq!(value_at(&read, "C1")["value"], "2027-01-05 09:05:07", "{read}");
    let bad = excel_edit_cells(&path, "S", &json!([{ "cell": "D1", "type": "date", "value": "2026-02-30" }]));
    assert!(!bad.ok, "{}", bad.value);
    // 시트 이름의 대소문자는 읽기와 고치기가 같게 본다.
    let lower = excel_edit_cells(&path, "s", &json!([{ "cell": "E1", "value": 1 }]));
    assert!(lower.ok, "{}", lower.message);
}

#[test]
fn what_excel_cannot_open_is_refused_with_the_reason() {
    let folder = Folder::new();
    let refused = |name: &str, sheets: Value| {
        let path = folder.file(name);
        let result = excel_create(&path, &sheets);
        assert!(!result.ok && !path.exists(), "{name}: {}", result.value);
        result.message
    };
    assert!(refused("dup.xlsx", json!([{ "name": "Data", "rows": [] }, { "name": "data", "rows": [] }])).contains("data"));
    let long = "x".repeat(33_000);
    assert!(refused("long.xlsx", json!([{ "name": "S", "rows": [[{ "type": "string", "value": long }]] }])).contains("32767"));
    assert!(refused("out.csv", json!([{ "name": "S", "rows": [[1]] }])).contains(".xlsx"));
    for (path, result) in [
        ("a.txt", docx_create(&folder.file("a.txt"), &[json!("x")]).message),
        ("b.txt", pdf_create(&folder.file("b.txt"), &[json!("x")]).message),
        ("c.txt", ppt_create(&folder.file("c.txt"), &json!([{ "title": "x" }])).message),
    ] {
        assert!(!folder.file(path).exists(), "{path}: {result}");
    }
}

// ---------------------------------------------------------------- 엉뚱한·깨진 파일

#[test]
fn a_file_that_is_not_what_its_name_says_gets_a_clear_message() {
    let folder = Folder::new();
    let text = folder.write("data.xlsx", b"name,qty\napple,3\n");
    let read = excel_read(&text, "", "");
    assert!(!read.ok && read.message.contains("not an Office file"), "{}", read.message);
    let locked = folder.write("locked.docx", &[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0, 0, 0, 0]);
    let read = docx_read(&locked);
    assert!(!read.ok && (read.message.contains("password") || read.message.contains("암호")), "{}", read.message);
    let as_docx = folder.write("paper.docx", &packed_two_pages());
    assert!(docx_read(&as_docx).message.contains("pdf_read"));
}

/// 잘린 파일·임의의 바이트가 섞인 파일에서 멈추거나 죽지 않는다.
#[test]
fn damaged_documents_end_in_a_result_or_an_error() {
    let folder = Folder::new();
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    let mutate = |original: &[u8], next: &mut dyn FnMut() -> usize| {
        let mut bytes = original.to_vec();
        if next() % 3 == 0 {
            bytes.truncate(next() % bytes.len());
        }
        for _ in 0..next() % 12 {
            if bytes.is_empty() {
                break;
            }
            let at = next() % bytes.len();
            bytes[at] = match next() % 4 {
                0 => b'<',
                1 => b'9',
                2 => b'R',
                _ => (next() % 256) as u8,
            };
        }
        bytes
    };
    let pdf_file = packed_two_pages();
    let deep = format!("%PDF-1.7\n1 0 obj\n{}\nendobj\ntrailer << /Root 1 0 R >>", "[".repeat(200_000)).into_bytes();
    assert!(pdf_read(&folder.write("deep.pdf", &deep)).ok);
    for _ in 0..600 {
        let path = folder.write("m.pdf", &mutate(&pdf_file, &mut next));
        let _ = pdf_read(&path);
    }
    let xml = "<w:document><w:body><w:tbl><w:tr><w:tc><w:tcPr><w:gridSpan w:val=\"999999999\"/></w:tcPr><w:p><w:r><w:t>a</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body></w:document>";
    for _ in 0..300 {
        let damaged = String::from_utf8_lossy(&mutate(xml.as_bytes(), &mut next)).into_owned();
        let _ = docx_read(&folder.zip("m.docx", &[("word/document.xml", &damaged)]));
    }
    let nested = format!("<w:document><w:body>{}{}</w:body></w:document>", "<w:tbl><w:tr><w:tc>".repeat(20_000), "</w:tc></w:tr></w:tbl>".repeat(20_000));
    let _ = docx_read(&folder.zip("nested.docx", &[("word/document.xml", &nested)]));
    let book = std::fs::read(workbook(&folder, "w.xlsx", "<row r=\"1\"><c r=\"A1\" s=\"1\"><v>1e308</v></c><c r=\"B1\" s=\"6\"><v>-1e308</v></c></row>", "")).unwrap();
    assert!(excel_read(&folder.file("w.xlsx"), "", "").ok);
    for _ in 0..300 {
        let path = folder.write("m.xlsx", &mutate(&book, &mut next));
        let _ = excel_read(&path, "", "");
    }
}

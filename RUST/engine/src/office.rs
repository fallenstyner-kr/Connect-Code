//! 오피스 문서 도구 — 원본 `src/engine/tools/impls/office/officeTools.ts` + `src/cowork/office/`.
//!
//! xlsx/pptx 는 ZIP 아카이브(XML)다. `zip` crate 로 읽고 쓴다.
//! - xlsx: `xl/workbook.xml`(시트 목록) · `xl/worksheets/sheetN.xml`(셀) · `xl/sharedStrings.xml`(문자열)
//! - pptx: `ppt/presentation.xml`(슬라이드 목록) · `ppt/slides/slideN.xml`(텍스트)
//!
//! 7개 도구: `excel_describe` · `excel_read` · `excel_create` · `excel_edit_cells` ·
//! `ppt_create` · `ppt_describe` · `ppt_read_text`.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;

/// 도구 결과 — 성공 + JSON 값, 또는 에러 메시지.
pub struct OfficeResult {
    pub ok: bool,
    pub value: Value,
    pub message: String,
}

impl OfficeResult {
    pub fn ok(value: Value) -> Self {
        OfficeResult {
            ok: true,
            value,
            message: "ok".into(),
        }
    }
    pub fn err(message: impl Into<String>) -> Self {
        OfficeResult {
            ok: false,
            value: json!({}),
            message: message.into(),
        }
    }
}

// ---------------------------------------------------------------- zip 헬퍼

/// 오피스 파일이 아니거나 열 수 없는 까닭 — 확장자와 내용이 다른 파일이 흔하다.
fn package_kind(path: &Path) -> Result<(), String> {
    use std::io::Read;
    let mut head = Vec::with_capacity(8);
    std::fs::File::open(path).and_then(|f| f.take(8).read_to_end(&mut head)).map_err(|e| e.to_string())?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if head.starts_with(&[0xd0, 0xcf, 0x11, 0xe0]) {
        return Err(crate::i18n::tr(
            &format!("'{name}' 은(는) 암호가 걸려 있거나 옛 형식(.doc/.xls/.ppt)의 파일이라 읽지 못합니다. 암호를 풀고 .docx/.xlsx/.pptx 로 다시 저장해 주세요."),
            &format!("'{name}' is password-protected or an old binary Office file (.doc/.xls/.ppt) and cannot be read. Ask the user to save it as .docx/.xlsx/.pptx without a password."),
        ));
    }
    if head.starts_with(b"%PDF") {
        return Err(format!("'{name}' is a PDF file — use pdf_read"));
    }
    if !head.starts_with(b"PK") {
        return Err(format!("'{name}' is not an Office file (not a zip package; it may be empty, plain text or CSV) — use read_file for text"));
    }
    Ok(())
}

/// XML 부품의 바이트 → 글. UTF-16 도 규격에 있다.
fn decode_part(raw: Vec<u8>) -> Option<String> {
    let units = |big: bool| -> Vec<u16> {
        raw[2..].chunks_exact(2).map(|c| if big { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) }).collect()
    };
    let big = match raw.get(..2) {
        Some([0xfe, 0xff]) => true,
        Some([0xff, 0xfe]) => false,
        _ => return String::from_utf8(raw).ok(),
    };
    // 바꿔 쓰면 UTF-8 이 되므로 선언도 맞춘다.
    String::from_utf16(&units(big)).ok().map(|t| t.replacen("encoding=\"UTF-16\"", "encoding=\"UTF-8\"", 1))
}

/// ZIP 아카이브를 읽는다 — 경로 → 내용(문자열) 맵 (SEC-H10: Zip-Bomb OOM 방어 상한).
pub(crate) fn read_zip(path: &Path) -> Result<HashMap<String, String>, String> {
    // 압축 폭탄만 막는 상한 — 6만 행 시트 하나가 풀면 30MB 쯤이다.
    const MAX_ZIP_ENTRIES: usize = 20_000;
    const MAX_ENTRY_BYTES: u64 = 256 * 1024 * 1024;
    const MAX_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
    package_kind(path)?;
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("damaged Office file: {e}"))?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(format!("archive exceeds max entry count ({MAX_ZIP_ENTRIES})"));
    }
    let mut out = HashMap::new();
    let mut total_bytes = 0u64;
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| format!("damaged Office file: {e}"))?;
        let name = entry.name().to_string();
        if name.ends_with('/') {
            continue;
        }
        // XML/rels 외 바이너리 부품은 압축 해제 전에 건너뛴다.
        let lower = name.to_ascii_lowercase();
        let is_xml_part = lower.ends_with(".xml") || lower.ends_with(".rels");
        if !is_xml_part {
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
        match decode_part(raw) {
            Some(text) => {
                out.insert(name, text);
            }
            // 덧붙은 자료(customXml 따위)는 읽지 않는 부품이라 넘어간다.
            None if ["word/", "xl/", "ppt/", "_rels/", "["].iter().any(|p| name.starts_with(p)) => {
                return Err(format!("unreadable entry {name}: not UTF-8 or UTF-16 text"));
            }
            None => {}
        }
    }
    Ok(out)
}

/// 만드는 도구는 제 형식의 확장자에만 쓴다 — `.csv` 이름의 xlsx 는 아무것도 열지 못한다.
pub(crate) fn require_extension(path: &Path, tool: &str, extension: &str) -> Result<(), String> {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case(extension)) {
        return Ok(());
    }
    let hint = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("csv") || e.eq_ignore_ascii_case("txt")) {
        " (use write_file for plain text such as CSV)"
    } else {
        ""
    };
    Err(format!("{tool} writes .{extension} files only — use a path that ends in .{extension}{hint}"))
}

/// ZIP 아카이브를 쓴다 — 내용 맵 → 파일.
fn write_zip(path: &Path, entries: &HashMap<String, String>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    use std::io::Write;
    let file = crate::storage::create_new_file(path).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::FileOptions::default();
    // 정렬 — 결정적 출력.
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

// ---------------------------------------------------------------- 셀 참조

/// Excel 시트 한도(`XFD1048576`).
const MAX_EXCEL_COL: usize = 16_384;
const MAX_EXCEL_ROW: usize = 1_048_576;

/// "A1" → (열 1-based, 행 1-based).
fn parse_ref(ref_: &str) -> Option<(usize, usize)> {
    let ref_ = ref_.trim();
    let mut col = 0usize;
    let mut row = 0usize;
    let mut seen_digit = false;
    for c in ref_.chars() {
        if c.is_ascii_alphabetic() {
            if seen_digit {
                return None;
            }
            col = col * 26 + (c.to_ascii_uppercase() as usize - 'A' as usize + 1);
            // V-08: Excel 한도(XFD)를 넘으면 곱셈이 넘치기 전에 거절한다.
            if col > MAX_EXCEL_COL {
                return None;
            }
        } else if c.is_ascii_digit() {
            seen_digit = true;
            row = row * 10 + (c as usize - '0' as usize);
            if row > MAX_EXCEL_ROW {
                return None;
            }
        } else {
            return None;
        }
    }
    if col == 0 || row == 0 {
        return None;
    }
    Some((col, row))
}

/// 열 번호(1-based) → 문자("A", "B", …, "AA").
fn col_letter(col: usize) -> String {
    let mut s = String::new();
    let mut c = col;
    while c > 0 {
        c -= 1;
        s.insert(0, (b'A' + (c % 26) as u8) as char);
        c /= 26;
    }
    s
}

/// (열, 행) → "A1".
fn make_ref(col: usize, row: usize) -> String {
    format!("{}{}", col_letter(col), row)
}

// ---------------------------------------------------------------- xlsx 읽기

/// xlsx 시트 목록 — 이름 + 범위.
pub fn excel_describe(path: &Path) -> OfficeResult {
    let entries = match read_zip(path) {
        Ok(e) => e,
        Err(e) => return OfficeResult::err(e),
    };
    let wb = match entries.get("xl/workbook.xml") {
        Some(w) => w,
        None => return OfficeResult::err("not a valid xlsx: missing xl/workbook.xml"),
    };
    let rels = entries
        .get("xl/_rels/workbook.xml.rels")
        .map(|s| s.as_str())
        .unwrap_or("");
    let sheets = match crate::xlsx::workbook_sheets(wb) {
        Ok(s) => s,
        Err(e) => return OfficeResult::err(format!("not a valid xlsx: {e}")),
    };
    let rel_map: HashMap<String, String> = crate::xlsx::relationships(rels)
        .into_iter()
        .map(|(id, _, target)| (id, target))
        .collect();
    let mut out = Vec::new();
    for (name, rid) in &sheets {
        let target = rel_map
            .get(rid)
            .cloned()
            .unwrap_or_else(|| format!("worksheets/sheet{}.xml", out.len() + 1));
        let sheet_path = resolve_workbook_rel_target(&target);
        let cells = match entries.get(&sheet_path) {
            Some(xml) => match crate::xlsx::read_cells(xml, &[]) {
                Ok(c) => c,
                Err(e) => return OfficeResult::err(format!("{sheet_path}: {e}")),
            },
            None => Vec::new(),
        };
        let (rows, cols) = sheet_extent(&cells);
        out.push(json!({ "name": name, "rows": rows, "columns": cols }));
    }
    OfficeResult::ok(json!({
        "path": path.to_string_lossy().to_string(),
        "sheets": out,
    }))
}

/// 읽은 칸 → (최대 행, 최대 열).
fn sheet_extent(cells: &[crate::xlsx::CellValue]) -> (usize, usize) {
    cells.iter().fold((0, 0), |(r, c), cell| (r.max(cell.row), c.max(cell.column)))
}

/// xlsx 셀 읽기 — 범위 → 값 목록.
pub fn excel_read(path: &Path, sheet: &str, range: &str) -> OfficeResult {
    let entries = match read_zip(path) {
        Ok(e) => e,
        Err(e) => return OfficeResult::err(e),
    };
    // 시트 이름 → 경로. 생략하면 첫 시트 (36차 QA: 시트가 하나뿐인 파일에서도 거절해 턴이 낭비됐다).
    let names: Vec<String> = entries
        .get("xl/workbook.xml")
        .and_then(|xml| crate::xlsx::workbook_sheets(xml).ok())
        .map(|sheets| sheets.into_iter().map(|(name, _)| name).collect())
        .unwrap_or_default();
    let wanted = match (sheet.trim().is_empty(), names.first()) {
        (true, Some(first)) => first.as_str(),
        _ => sheet,
    };
    let Some((sheet, sheet_path)) = find_sheet(&entries, wanted) else {
        return OfficeResult::err(format!("sheet not found: {wanted} (sheets: {})", names.join(", ")));
    };
    let sheet_xml = match entries.get(&sheet_path) {
        Some(s) => s.clone(),
        None => return OfficeResult::err(format!("sheet file missing: {sheet_path}")),
    };
    let shared = match load_shared_strings(&entries) {
        Ok(s) => s,
        Err(e) => return OfficeResult::err(e),
    };
    let cells = match crate::xlsx::read_cells(&sheet_xml, &shared) {
        Ok(c) => c,
        Err(e) => return OfficeResult::err(format!("{sheet_path}: {e}")),
    };
    // 범위 파싱 — 생략 시 시트 전체 범위, 지정 시 "A1" 또는 "A1:C50" (`BUG-004`).
    let effective_range = if range.trim().is_empty() {
        let (max_row, max_col) = sheet_extent(&cells);
        if max_row == 0 || max_col == 0 {
            "A1".to_string()
        } else {
            format!("A1:{}", make_ref(max_col, max_row))
        }
    } else {
        range.trim().to_string()
    };
    // 읽을 수 없는 범위는 오류로 알린다 — 조용히 A1 로 바꾸면 엉뚱한 값이 `ok:true` 로 돌아간다 (plan/41 Q-39).
    let (start, end) = match parse_range(&effective_range) {
        Ok(r) => r,
        Err(bad) => {
            return OfficeResult::err(format!(
                "invalid range '{bad}' — use a cell like A1 or a block like A1:C50 (no sheet name; pass it as `sheet`)"
            ))
        }
    };
    let (sc, sr) = (start.0.min(end.0), start.1.min(end.1));
    let (ec, er) = (start.0.max(end.0), start.1.max(end.1));
    // 표시 형식 · 날짜 체계 · "열 때 다시 계산" 표시.
    let formats = entries.get("xl/styles.xml").map(|x| crate::xlsx::cell_formats(x)).unwrap_or_default();
    let (date1904, stale) = entries.get("xl/workbook.xml").map(|x| workbook_flags(x)).unwrap_or_default();
    let mut uncalculated = false;
    let mut out: Vec<Value> = Vec::new();
    for cell in &cells {
        if cell.column < sc || cell.column > ec || cell.row < sr || cell.row > er {
            continue;
        }
        let is_formula = cell.formula.is_some() || cell.follows.is_some();
        if cell.value.is_empty() && !is_formula {
            continue;
        }
        let mut entry = json!({ "ref": make_ref(cell.column, cell.row) });
        // 49차 BUG-011: 고친 뒤 다시 계산하지 않은 결과는 지금 값이 아니다.
        if is_formula && (stale || !cell.stored) {
            entry["calculated"] = json!(false);
            uncalculated = true;
        } else {
            let format = formats.get(cell.style).filter(|_| cell.numeric);
            match format.and_then(|f| crate::xlsx::formatted_number(&cell.value, f, date1904)) {
                Some((text, kind)) => {
                    entry["value"] = json!(text);
                    entry["type"] = json!(kind);
                    // 저장된 수도 함께 — 모델이 계산에 쓰고, 서식 해석이 틀려도 원래 값이 남는다.
                    entry["raw"] = json!(cell.value);
                }
                None => entry["value"] = json!(cell.value),
            }
        }
        if let Some((anchor, body)) = &cell.follows {
            let kind = if cell.formula.is_some() { "shared formula" } else { "array formula" };
            entry["formula"] = json!(format!("{kind} of {anchor}: ={body}"));
        } else if let Some(formula) = &cell.formula {
            entry["formula"] = json!(if formula.is_empty() { "(shared formula)".to_string() } else { format!("={formula}") });
        }
        out.push(entry);
    }
    let mut result = json!({
        "path": path.to_string_lossy().to_string(),
        "sheet": sheet,
        "sheets": names,
        "range": effective_range,
        "cells": out,
    });
    if uncalculated {
        result["note"] = json!("Cells with calculated=false hold formulas that have not been calculated yet; Excel calculates them when it opens the file. No value is given: never present an earlier total as current. Compute from the input cells if you need a number, and say that you did.");
    }
    OfficeResult::ok(result)
}

/// (1904 날짜 체계, 열 때 다시 계산) — Excel 은 저장할 때 뒤의 표시를 지운다.
fn workbook_flags(workbook_xml: &str) -> (bool, bool) {
    let Ok(root) = crate::xlsx::parse_document(workbook_xml) else {
        return (false, false);
    };
    let on = |element: &str, attribute: &str| {
        root.child(element).and_then(|e| e.attr(attribute)).is_some_and(|v| v == "1" || v == "true")
    };
    (on("workbookPr", "date1904"), on("calcPr", "fullCalcOnLoad"))
}

fn resolve_workbook_rel_target(target: &str) -> String {
    let normalized = target.replace('\\', "/");
    if let Some(abs) = normalized.strip_prefix('/') {
        abs.to_string()
    } else if normalized.starts_with("xl/") {
        normalized
    } else {
        format!("xl/{}", normalized.trim_start_matches("./"))
    }
}

/// 시트 이름 → (워크북에 적힌 이름, xl/worksheets/sheetN.xml). Excel 은 대소문자를 가리지 않는다.
fn find_sheet(entries: &HashMap<String, String>, sheet: &str) -> Option<(String, String)> {
    let sheets = crate::xlsx::workbook_sheets(entries.get("xl/workbook.xml")?).ok()?;
    let found = sheets.iter().position(|(name, _)| name == sheet).or_else(|| {
        let wanted = sheet.to_lowercase();
        sheets.iter().position(|(name, _)| name.to_lowercase() == wanted)
    })?;
    let (name, rid) = sheets.into_iter().nth(found)?;
    let rels = entries
        .get("xl/_rels/workbook.xml.rels")
        .map(|s| s.as_str())
        .unwrap_or("");
    let target = crate::xlsx::relationships(rels)
        .into_iter()
        .find(|(id, _, _)| *id == rid)
        .map(|(_, _, target)| target)
        .unwrap_or_else(|| "worksheets/sheet1.xml".to_string());
    Some((name, resolve_workbook_rel_target(&target)))
}

/// sharedStrings.xml → 문자열 목록. 파일이 없으면 빈 목록, 깨졌으면 오류.
fn load_shared_strings(entries: &HashMap<String, String>) -> Result<Vec<String>, String> {
    match entries.get("xl/sharedStrings.xml") {
        Some(xml) => crate::xlsx::shared_strings(xml).map_err(|e| format!("xl/sharedStrings.xml: {e}")),
        None => Ok(Vec::new()),
    }
}

/// "A1" 또는 "A1:C50" → ((열,행), (열,행)). 읽을 수 없으면 입력 그대로를 `Err` 로 돌려준다.
fn parse_range(range: &str) -> Result<((usize, usize), (usize, usize)), String> {
    let range = range.trim();
    let bad = || range.to_string();
    if let Some((a, b)) = range.split_once(':') {
        let start = parse_ref(a).ok_or_else(bad)?;
        let end = parse_ref(b).ok_or_else(bad)?;
        Ok((start, end))
    } else {
        let r = parse_ref(range).ok_or_else(bad)?;
        Ok((r, r))
    }
}

// ---------------------------------------------------------------- xlsx 쓰기

fn format_excel_number(v: Option<&Value>) -> Result<String, String> {
    let val = v.ok_or_else(|| "missing numeric cell value".to_string())?;
    if let Some(i) = val.as_i64() {
        return Ok(i.to_string());
    }
    if let Some(u) = val.as_u64() {
        return Ok(u.to_string());
    }
    if let Some(f) = val.as_f64() {
        if !f.is_finite() {
            return Err("non-finite excel numeric value".to_string());
        }
        return Ok(f.to_string());
    }
    Err(format!("expected numeric cell value, got: {val}"))
}

fn infer_cell_type_and_value(cell: &Value) -> Result<(String, Option<Value>), String> {
    let inferred = infer_cell(cell)?;
    // 길이 제한은 값이 어떤 꼴로 왔든 같다.
    if let Some(Value::String(s)) = &inferred.1 {
        let limit = if inferred.0 == "formula" { MAX_FORMULA_TEXT } else { crate::xlsx::MAX_CELL_TEXT };
        let length = s.encode_utf16().count();
        if length > limit {
            return Err(format!("cell {} is {length} characters long; Excel allows {limit} — split it over several cells", inferred.0));
        }
    }
    Ok(inferred)
}

/// Excel 의 수식 길이 한도.
const MAX_FORMULA_TEXT: usize = 8_192;

fn infer_cell(cell: &Value) -> Result<(String, Option<Value>), String> {
    match cell {
        Value::Null => Ok(("blank".to_string(), None)),
        // `=` 로 시작하는 값은 수식이다 — 글자로 저장하려면 {"type":"string"} 으로 지정한다(BUG-021).
        Value::String(s) if is_formula_text(s) => Ok(("formula".to_string(), Some(Value::String(s.clone())))),
        Value::String(s) => Ok(("string".to_string(), Some(Value::String(s.clone())))),
        Value::Bool(b) => Ok(("boolean".to_string(), Some(Value::Bool(*b)))),
        Value::Number(n) => Ok(("number".to_string(), Some(Value::Number(n.clone())))),
        Value::Object(map) => {
            let explicit = map.get("type").and_then(|v| v.as_str()).map(str::trim);
            let val_opt = map.get("value").cloned();
            let t = match explicit {
                Some(t) if !t.is_empty() => t.to_string(),
                _ => match val_opt.as_ref() {
                    Some(Value::Null) => "blank".to_string(),
                    Some(Value::String(s)) if is_formula_text(s) => "formula".to_string(),
                    Some(Value::String(_)) => "string".to_string(),
                    Some(Value::Bool(_)) => "boolean".to_string(),
                    Some(Value::Number(_)) => "number".to_string(),
                    Some(other) => {
                        return Err(format!("unsupported excel cell value: {other}"));
                    }
                    None => {
                        return Err("excel cell object must provide 'value' or 'type'".to_string());
                    }
                },
            };
            if !matches!(t.as_str(), "string" | "number" | "boolean" | "blank" | "formula" | "date" | "time" | "datetime") {
                return Err(format!("unsupported excel cell type: {t}"));
            }
            Ok((t, val_opt))
        }
        other => Err(format!("invalid excel cell entry: {other}")),
    }
}

/// `{"type":"date"|"time"|"datetime","value":"…"}` → 쓸 날짜·시각.
fn temporal(kind: &str, value: Option<&Value>) -> Result<crate::xlsx::Temporal, String> {
    let text = value.and_then(Value::as_str).ok_or_else(|| format!("a {kind} cell needs a text value such as \"2026-12-27\" or \"13:45\""))?;
    crate::xlsx::Temporal::parse(kind, text)
}

/// 칸 글의 줄바꿈은 `\n` 하나로.
fn newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// `=A1+B1` 처럼 수식으로 읽을 글자인가 — `=` 하나만 있거나 `==` 로 시작하는 구분선은 글자다.
fn is_formula_text(s: &str) -> bool {
    s.len() > 1 && s.starts_with('=') && !s.starts_with("==")
}

/// 새 xlsx 생성.
/// Excel 시트 이름 규칙 — 31자 이하, `\ / ? * [ ] :` 금지, 앞뒤 작은따옴표 금지, 비어 있으면 안 됨.
/// 이를 어기면 Excel·openpyxl 모두 그 통합 문서를 열지 못한다(BUG-108).
fn validate_sheet_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("sheet name must not be empty".into());
    }
    if name.chars().count() > 31 {
        return Err(format!("sheet name '{name}' is longer than Excel allows (31 characters)"));
    }
    const FORBIDDEN: &[char] = &['\\', '/', '?', '*', '[', ']', ':'];
    if let Some(c) = name.chars().find(|c| FORBIDDEN.contains(c)) {
        return Err(format!("sheet name '{name}' contains a character Excel does not allow: '{c}'"));
    }
    if name.starts_with('\'') || name.ends_with('\'') {
        return Err(format!("sheet name '{name}' cannot start or end with a single quote"));
    }
    Ok(())
}

/// 파일에 쓸 칸 하나.
enum NewCell {
    Blank,
    Text(usize),
    Number(String),
    Formula(String),
    Bool(bool),
    When(String, &'static str),
}

/// 시트 이름과 칸 — 이름이 겹치거나 Excel 이 열 수 없으면 오류.
fn parse_sheet_names(sheets: &[Value]) -> Result<Vec<String>, String> {
    let given: Vec<Option<&str>> = sheets.iter().map(|s| s["name"].as_str().filter(|n| !n.is_empty())).collect();
    let mut taken: std::collections::HashSet<String> = std::collections::HashSet::new();
    for name in given.iter().flatten() {
        // BUG-108: Excel 이 금지하는 문자 · 길이를 받아 주면 엑셀도 openpyxl 도 열지 못하는 파일이 된다.
        validate_sheet_name(name)?;
        if !taken.insert(name.to_lowercase()) {
            return Err(format!("two sheets are named '{name}' (Excel ignores letter case) — give each sheet its own name"));
        }
    }
    let mut next = 0usize;
    Ok(given
        .into_iter()
        .map(|name| match name {
            Some(name) => name.to_string(),
            None => loop {
                next += 1;
                let candidate = format!("Sheet{next}");
                if taken.insert(candidate.to_lowercase()) {
                    break candidate;
                }
            },
        })
        .collect())
}

pub fn excel_create(path: &Path, sheets: &Value) -> OfficeResult {
    if std::fs::symlink_metadata(path).is_ok() {
        return OfficeResult::err(format!("file already exists: {}", path.display()));
    }
    if let Err(e) = require_extension(path, "excel_create", "xlsx") {
        return OfficeResult::err(e);
    }
    let sheets_arr = match sheets.as_array() {
        Some(a) => a,
        None => return OfficeResult::err("sheets must be an array"),
    };
    if sheets_arr.is_empty() {
        return OfficeResult::err("sheets must not be empty");
    }
    let names = match parse_sheet_names(sheets_arr) {
        Ok(n) => n,
        Err(e) => return OfficeResult::err(e),
    };
    // 파싱 + sharedStrings 수집 (BUG-006: 원시값 · 무타입 객체 · float 지원 + 잘못된 입력 명시 오류).
    let mut parsed_sheets: Vec<(String, Vec<Vec<NewCell>>)> = Vec::new();
    let mut shared: Vec<String> = Vec::new();
    let mut shared_index: HashMap<String, usize> = HashMap::new();
    for (idx, (sh, name)) in sheets_arr.iter().zip(names).enumerate() {
        let Some(sh_obj) = sh.as_object() else {
            return OfficeResult::err(format!("sheet {} must be an object", idx + 1));
        };
        for key in sh_obj.keys() {
            if !matches!(key.as_str(), "name" | "rows") {
                return OfficeResult::err(format!(
                    "sheet {} has unsupported key '{}'; expected 'name' and 'rows'",
                    idx + 1,
                    key
                ));
            }
        }
        let Some(rows_val) = sh_obj.get("rows") else {
            return OfficeResult::err(format!("sheet '{}' is missing required 'rows' array", name));
        };
        let Some(rows_arr) = rows_val.as_array() else {
            return OfficeResult::err("sheet 'rows' must be an array");
        };
        let mut parsed_rows = Vec::new();
        for row in rows_arr {
            let Some(cells_arr) = row.as_array() else {
                return OfficeResult::err("each row in 'rows' must be an array");
            };
            let mut parsed_row = Vec::with_capacity(cells_arr.len());
            for cell in cells_arr {
                let (t, v) = match infer_cell_type_and_value(cell) {
                    Ok(tv) => tv,
                    Err(e) => return OfficeResult::err(e),
                };
                let text = || v.as_ref().and_then(|x| x.as_str()).unwrap_or("").to_string();
                parsed_row.push(match t.as_str() {
                    "string" => {
                        let s = newlines(&text());
                        let index = *shared_index.entry(s.clone()).or_insert_with(|| {
                            shared.push(s);
                            shared.len() - 1
                        });
                        NewCell::Text(index)
                    }
                    "number" => match format_excel_number(v.as_ref()) {
                        Ok(n) => NewCell::Number(n),
                        Err(e) => return OfficeResult::err(e),
                    },
                    "formula" => NewCell::Formula(text().trim_start_matches('=').to_string()),
                    "boolean" => NewCell::Bool(v.as_ref().and_then(|x| x.as_bool()).unwrap_or(false)),
                    "date" | "time" | "datetime" => {
                        let when = temporal(&t, v.as_ref()).and_then(|when| Ok(NewCell::When(when.serial(false)?, when.format_code())));
                        match when {
                            Ok(cell) => cell,
                            Err(e) => return OfficeResult::err(e),
                        }
                    }
                    _ => NewCell::Blank,
                });
            }
            parsed_rows.push(parsed_row);
        }
        parsed_sheets.push((name, parsed_rows));
    }
    // sharedStrings.xml.
    let mut ss = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<sst xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" count=\"{}\" uniqueCount=\"{}\">",
        shared.len(),
        shared.len()
    );
    for s in &shared {
        ss.push_str(&format!("<si><t xml:space=\"preserve\">{}</t></si>", escape_xml(s)));
    }
    ss.push_str("</sst>");
    // 시트 XML.
    let mut styles = crate::xlsx::StyleBook::new(BASE_STYLES.to_string());
    let mut sheet_xmls: Vec<String> = Vec::new();
    let mut wb_sheets = String::new();
    let mut has_formula = false;
    for (i, (name, rows)) in parsed_sheets.iter().enumerate() {
        let mut xml = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheetData>",
        );
        for (r, row) in rows.iter().enumerate() {
            xml.push_str(&format!("<row r=\"{}\">", r + 1));
            for (c, cell) in row.iter().enumerate() {
                let ref_ = make_ref(c + 1, r + 1);
                let style = match cell {
                    NewCell::When(_, code) => styles.style_for(0, Some(code), false),
                    NewCell::Text(index) if shared[*index].contains('\n') => styles.style_for(0, None, true),
                    _ => Ok(0),
                };
                let style = match style {
                    Ok(0) => String::new(),
                    Ok(n) => format!(" s=\"{n}\""),
                    Err(e) => return OfficeResult::err(e),
                };
                match cell {
                    NewCell::Text(index) => xml.push_str(&format!("<c r=\"{ref_}\"{style} t=\"s\"><v>{index}</v></c>")),
                    NewCell::Number(n) | NewCell::When(n, _) => xml.push_str(&format!("<c r=\"{ref_}\"{style}><v>{n}</v></c>")),
                    NewCell::Formula(f) => {
                        xml.push_str(&format!("<c r=\"{ref_}\"><f>{}</f></c>", escape_xml(f)));
                        has_formula = true;
                    }
                    NewCell::Bool(v) => xml.push_str(&format!("<c r=\"{ref_}\" t=\"b\"><v>{}</v></c>", u8::from(*v))),
                    NewCell::Blank => {}
                }
            }
            xml.push_str("</row>");
        }
        xml.push_str("</sheetData></worksheet>");
        sheet_xmls.push(xml);
        wb_sheets.push_str(&format!(
            "<sheet name=\"{}\" sheetId=\"{}\" r:id=\"rId{}\"/>",
            escape_xml(name),
            i + 1,
            i + 1
        ));
    }
    // workbook.xml.
    let wb = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><sheets>{}</sheets>{}</workbook>",
        wb_sheets,
        // 계산값 없이 저장하므로 열 때 다시 계산하게 한다.
        if has_formula { "<calcPr fullCalcOnLoad=\"1\"/>" } else { "" }
    );
    // rels.
    let mut rels = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
    );
    for i in 0..sheets_arr.len() {
        rels.push_str(&format!(
            "<Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet{}.xml\"/>",
            i + 1,
            i + 1
        ));
    }
    rels.push_str(
        "<Relationship Id=\"rId100\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings\" Target=\"sharedStrings.xml\"/>",
    );
    rels.push_str(STYLES_RELATIONSHIP);
    rels.push_str("</Relationships>");
    // [Content_Types].xml — 모든 XML 파트에 `+xml` 접미사를 포함한다 (`BUG-002`).
    let mut ct = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>",
    );
    for i in 0..sheets_arr.len() {
        ct.push_str(&format!(
            "<Override PartName=\"/xl/worksheets/sheet{}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>",
            i + 1
        ));
    }
    ct.push_str(
        "<Override PartName=\"/xl/sharedStrings.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml\"/>",
    );
    ct.push_str(STYLES_CONTENT_TYPE);
    ct.push_str("</Types>");
    // root rels.
    let root_rels: String = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>".into();
    // 파일 작성.
    let mut entries: HashMap<String, String> = HashMap::new();
    entries.insert("[Content_Types].xml".into(), ct);
    entries.insert("_rels/.rels".into(), root_rels);
    entries.insert("xl/workbook.xml".into(), wb);
    entries.insert("xl/_rels/workbook.xml.rels".into(), rels);
    entries.insert("xl/sharedStrings.xml".into(), ss);
    entries.insert("xl/styles.xml".into(), styles.xml);
    for (i, xml) in sheet_xmls.iter().enumerate() {
        entries.insert(format!("xl/worksheets/sheet{}.xml", i + 1), xml.clone());
    }
    match write_zip(path, &entries) {
        Ok(()) => OfficeResult::ok(json!({
            "path": path.to_string_lossy().to_string(),
            "sheets": sheets_arr.len(),
        })),
        Err(e) => OfficeResult::err(e),
    }
}

/// 서식을 하나도 쓰지 않는 통합 문서의 `styles.xml`.
const BASE_STYLES: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><fonts count=\"1\"><font><sz val=\"11\"/><name val=\"Calibri\"/></font></fonts><fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill></fills><borders count=\"1\"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs><cellXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/></cellXfs><cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles></styleSheet>";
const STYLES_RELATIONSHIP: &str = "<Relationship Id=\"rId101\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>";
const STYLES_CONTENT_TYPE: &str = "<Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>";

/// 기존 xlsx 셀 수정 — 대상 칸만 바꾸고 서식·수식·다른 부품은 그대로 둔다 (`BUG-001`).
/// 안전하게 바꿀 수 없는 구조면 **파일을 건드리지 않고** 사유를 돌려준다.
pub fn excel_edit_cells(path: &Path, sheet: &str, edits: &Value) -> OfficeResult {
    match edit_workbook(path, sheet, edits) {
        Ok(value) => OfficeResult::ok(value),
        Err(e) => OfficeResult::err(e),
    }
}

/// 입력 한 건 → 편집 명령. 날짜·시각은 통합 문서의 날짜 체계를 알아야 해서 따로 돌려준다.
fn parse_edit(edit: &Value) -> Result<(crate::xlsx::CellEdit, Option<crate::xlsx::Temporal>), String> {
    use crate::xlsx::NewValue;
    let reference = edit["cell"].as_str().unwrap_or("");
    let (column, row) = crate::xlsx::parse_cell_ref(reference)
        .ok_or_else(|| format!("invalid cell reference: {reference}"))?;
    let (kind, value) = infer_cell_type_and_value(edit)?;
    let value = value.as_ref();
    let mut when = None;
    let value = match kind.as_str() {
        "string" => NewValue::Text(newlines(
            value
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("{reference}: expected text value"))?,
        )),
        "number" => NewValue::Number(format_excel_number(value)?),
        "formula" => NewValue::Formula(
            value
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("{reference}: expected formula text"))?
                .trim_start_matches('=')
                .to_string(),
        ),
        "boolean" => NewValue::Bool(
            value
                .and_then(|v| v.as_bool())
                .ok_or_else(|| format!("{reference}: expected boolean value"))?,
        ),
        "date" | "time" | "datetime" => {
            when = Some(temporal(&kind, value).map_err(|e| format!("{reference}: {e}"))?);
            NewValue::Blank
        }
        _ => NewValue::Blank,
    };
    Ok((crate::xlsx::CellEdit { column, row, value }, when))
}

/// 시트에 놓인 표의 머리글 범위.
fn table_headers(
    entries: &HashMap<String, String>,
    sheet_path: &str,
) -> Vec<((usize, usize), (usize, usize))> {
    let Some((folder, file)) = sheet_path.rsplit_once('/') else {
        return Vec::new();
    };
    let Some(rels) = entries.get(&format!("{folder}/_rels/{file}.rels")) else {
        return Vec::new();
    };
    crate::xlsx::relationships(rels)
        .into_iter()
        .filter(|(_, kind, _)| kind.ends_with("/table"))
        .filter_map(|(_, _, target)| {
            let part = match target.strip_prefix('/') {
                Some(absolute) => absolute.to_string(),
                None => format!("xl/{}", target.trim_start_matches("../")),
            };
            let root = crate::xlsx::parse_document(entries.get(&part)?).ok()?;
            if root.attr("headerRowCount").as_deref() == Some("0") {
                return None;
            }
            let (from, to) = crate::xlsx::parse_area(&root.attr("ref")?)?;
            Some((from, (to.0, from.1)))
        })
        .collect()
}

fn edit_workbook(path: &Path, sheet: &str, edits: &Value) -> Result<Value, String> {
    let entries = read_zip(path)?;
    let (_, sheet_path) =
        find_sheet(&entries, sheet).ok_or_else(|| format!("sheet not found: {sheet}"))?;
    let sheet_xml = entries
        .get(&sheet_path)
        .ok_or_else(|| format!("sheet file missing: {sheet_path}"))?;
    let edits_arr = edits.as_array().ok_or("edits must be an array")?;
    let date1904 = entries.get("xl/workbook.xml").map(|x| workbook_flags(x).0).unwrap_or(false);
    let mut parsed = Vec::with_capacity(edits_arr.len());
    let mut formats: HashMap<(usize, usize), String> = HashMap::new();
    for edit in edits_arr {
        let (mut edit, when) = parse_edit(edit)?;
        formats.remove(&(edit.column, edit.row));
        if let Some(when) = when {
            edit.value = crate::xlsx::NewValue::Number(when.serial(date1904)?);
            formats.insert((edit.column, edit.row), when.format_code().to_string());
        }
        parsed.push(edit);
    }
    let needs_style = !formats.is_empty()
        || parsed.iter().any(|e| matches!(&e.value, crate::xlsx::NewValue::Text(t) if t.contains('\n')));
    let had_styles = entries.contains_key("xl/styles.xml");
    let mut styles = needs_style.then(|| {
        crate::xlsx::StyleBook::new(entries.get("xl/styles.xml").cloned().unwrap_or_else(|| BASE_STYLES.to_string()))
    });
    let result = crate::xlsx::edit_sheet_styled(sheet_xml, &parsed, &table_headers(&entries, &sheet_path), styles.as_mut(), &formats)?;

    let mut changed: HashMap<String, String> = HashMap::new();
    if let Some(book) = styles.filter(|b| b.changed) {
        // 서식 파일이 없던 통합 문서에는 관계와 형식 선언도 넣는다.
        if !had_styles {
            for (part, close, entry) in [
                ("xl/_rels/workbook.xml.rels", "</Relationships>", STYLES_RELATIONSHIP),
                ("[Content_Types].xml", "</Types>", STYLES_CONTENT_TYPE),
            ] {
                let xml = entries.get(part).ok_or_else(|| format!("not a valid xlsx: missing {part}"))?;
                changed.insert(part.to_string(), xml.replacen(close, &format!("{entry}{close}"), 1));
            }
        }
        changed.insert("xl/styles.xml".into(), book.xml);
    }
    let mut removed: Vec<String> = Vec::new();
    // 바꾼 값을 참조하는 수식이 낡은 결과를 보이지 않게 한다.
    let has_formula = entries.iter().any(|(name, xml)| {
        name.starts_with("xl/worksheets/") && (xml.contains("<f>") || xml.contains("<f ") || xml.contains(":f>"))
    });
    if has_formula || !result.removed_formulas.is_empty() {
        if let Some(workbook) = entries.get("xl/workbook.xml") {
            changed.insert("xl/workbook.xml".into(), crate::xlsx::force_full_calculation(workbook)?);
        }
    }
    // 수식을 지웠으면 계산 순서 목록(calcChain)이 어긋난다 — 지우면 Excel 이 다시 만든다.
    if !result.removed_formulas.is_empty() && entries.contains_key("xl/calcChain.xml") {
        removed.push("xl/calcChain.xml".into());
        for (part, attribute) in [("xl/_rels/workbook.xml.rels", "Target"), ("[Content_Types].xml", "PartName")] {
            if let Some(xml) = changed.get(part).or_else(|| entries.get(part)) {
                let cleaned = crate::xlsx::remove_children(xml, |e| {
                    e.attr(attribute).map(|v| v.ends_with("calcChain.xml")).unwrap_or(false)
                })?;
                changed.insert(part.to_string(), cleaned);
            }
        }
    }
    changed.insert(sheet_path, result.xml);
    let recalculate = changed.contains_key("xl/workbook.xml");
    rewrite_zip(path, &changed, &removed)?;
    let mut value = json!({
        "path": path.to_string_lossy().to_string(),
        "sheet": sheet,
        "edits": edits_arr.len(),
        "removedFormulas": result.removed_formulas,
    });
    if recalculate {
        value["note"] = json!("Formulas are recalculated only when Excel opens the file, so excel_read shows them without values until then.");
    }
    Ok(value)
}

/// 바뀐 부품만 새로 쓰고 나머지는 압축된 원본 그대로 옮긴 뒤, 임시 파일을 원본 위에 바꿔 놓는다.
/// 중간에 실패하면 원본은 그대로다.
fn rewrite_zip(path: &Path, changed: &HashMap<String, String>, removed: &[String]) -> Result<(), String> {
    use std::io::Write;
    let temp = path.with_extension(format!("xlsx.tmp-{}", uuid::Uuid::new_v4().simple()));
    let result = (|| -> Result<(), String> {
        let source = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let mut archive = zip::ZipArchive::new(source).map_err(|e| e.to_string())?;
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&temp).map_err(|e| e.to_string())?);
        let options = zip::write::FileOptions::default();
        // 원본에 없던 부품(새 styles.xml)은 끝에 더한다.
        let existing: std::collections::HashSet<String> = archive.file_names().map(str::to_string).collect();
        for (name, content) in changed.iter().filter(|(name, _)| !existing.contains(*name)) {
            writer.start_file(name.as_str(), options).map_err(|e| e.to_string())?;
            writer.write_all(content.as_bytes()).map_err(|e| e.to_string())?;
        }
        for index in 0..archive.len() {
            let entry = archive.by_index_raw(index).map_err(|e| e.to_string())?;
            let name = entry.name().to_string();
            if removed.contains(&name) {
                continue;
            }
            match changed.get(&name) {
                Some(content) => {
                    writer.start_file(name.as_str(), options).map_err(|e| e.to_string())?;
                    writer.write_all(content.as_bytes()).map_err(|e| e.to_string())?;
                }
                None => writer.raw_copy_file(entry).map_err(|e| e.to_string())?,
            }
        }
        writer.finish().map_err(|e| e.to_string())?;
        Ok(())
    })()
    .and_then(|()| {
        std::fs::rename(&temp, path).map_err(|e| format!("파일을 바꿔 쓰지 못했습니다(다른 프로그램이 열고 있을 수 있습니다): {e}"))
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

// ---------------------------------------------------------------- pptx

/// pptx 슬라이드 목록.
pub fn ppt_describe(path: &Path) -> OfficeResult {
    let entries = match read_zip(path) {
        Ok(e) => e,
        Err(e) => return OfficeResult::err(e),
    };
    let pres = match entries.get("ppt/presentation.xml") {
        Some(p) => p,
        None => return OfficeResult::err("not a valid pptx: missing ppt/presentation.xml"),
    };
    let rels = entries
        .get("ppt/_rels/presentation.xml.rels")
        .map(|s| s.as_str())
        .unwrap_or("");
    let slides = find_slides(pres, rels);
    let mut out = Vec::new();
    for (i, slide_path) in slides.iter().enumerate() {
        let (text, _) = slide_content(&entries, slide_path);
        let mut leading: String = text.chars().take(80).collect();
        if leading.len() < text.len() {
            leading.push('…');
        }
        out.push(json!({
            "slide": i + 1,
            "path": slide_path,
            "text": leading,
        }));
    }
    OfficeResult::ok(json!({
        "path": path.to_string_lossy().to_string(),
        "slides": out,
    }))
}

/// 슬라이드 한 장의 글(표는 행마다 한 줄, 다이어그램 글은 뒤에)과 합친 칸이 있었는지.
fn slide_content(entries: &HashMap<String, String>, slide_path: &str) -> (String, bool) {
    let parsed = entries.get(slide_path).map(|xml| crate::ooxml_text::slide_text(xml, false));
    let Some(Ok((mut lines, merged))) = parsed else {
        return ("[this slide could not be read: missing or damaged]".to_string(), false);
    };
    if let Some((folder, file)) = slide_path.rsplit_once('/') {
        let rels = entries.get(&format!("{folder}/_rels/{file}.rels")).map(String::as_str).unwrap_or("");
        for (_, kind, target) in crate::xlsx::relationships(rels) {
            if !kind.ends_with("/diagramData") {
                continue;
            }
            let data = entries.get(&resolve_rel_target(folder, &target)).map(|xml| crate::ooxml_text::slide_text(xml, false));
            match data {
                Some(Ok((found, _))) if !found.is_empty() => lines.push(format!("[diagram] {}", found.join(" / "))),
                _ => lines.push("[diagram: text not read]".to_string()),
            }
        }
    }
    (lines.join("\n"), merged)
}

/// `slide` 입력 → 슬라이드 번호. 숫자가 글로 와도 받는다.
pub fn parse_slide_number(value: &Value) -> Result<Option<usize>, String> {
    let number = match value {
        Value::Null => return Ok(None),
        Value::String(s) if s.trim().is_empty() => return Ok(None),
        Value::String(s) => s.trim().parse::<usize>().ok(),
        other => other.as_f64().filter(|n| n.fract() == 0.0 && *n >= 0.0).map(|n| n as usize),
    };
    number.map(Some).ok_or_else(|| format!("slide must be a slide number such as 2, not {value}"))
}

/// presentation.xml + rels → 슬라이드 경로 목록.
fn find_slides(pres: &str, rels: &str) -> Vec<String> {
    let sld_re = regex::Regex::new(r#"<p:sldId [^>]*?r:id="([^"]*)""#).ok();
    let rel_re = regex::Regex::new(
        r#"<Relationship [^>]*?Id="([^"]*)"[^>]*?Target="([^"]*)"[^>]*?/>|<Relationship [^>]*?Target="([^"]*)"[^>]*?Id="([^"]*)"[^>]*?/>"#,
    )
    .ok();
    let Some(sld_re) = sld_re else {
        return Vec::new();
    };
    let Some(rel_re) = rel_re else {
        return Vec::new();
    };
    let rel_map: HashMap<String, String> = rel_re
        .captures_iter(rels)
        .filter_map(|c| {
            Some((
                c.get(1).or_else(|| c.get(4))?.as_str().to_string(),
                c.get(2).or_else(|| c.get(3))?.as_str().to_string(),
            ))
        })
        .collect();
    sld_re
        .captures_iter(pres)
        .filter_map(|c| {
            let rid = c.get(1)?.as_str().to_string();
            let target = rel_map.get(&rid)?;
            Some(resolve_ppt_rel_target(target))
        })
        .collect()
}

/// `ppt/_rels/presentation.xml.rels` 의 `Target` → ZIP 안 경로 (Q-07). 상대(`slides/slide1.xml` · `./slides/…` · `../ppt/…`)와
/// 절대(`/ppt/slides/slide1.xml`) 표기를 모두 푼다 — 예전엔 절대 표기가 `ppt/ppt/…` 로 깨져 모든 슬라이드가 빈 글이었다.
fn resolve_ppt_rel_target(target: &str) -> String {
    resolve_rel_target("ppt", target)
}

/// 관계의 `Target` → ZIP 안 경로. `folder` 는 그 관계를 가진 파트가 있는 폴더.
fn resolve_rel_target(folder: &str, target: &str) -> String {
    let normalized = target.replace('\\', "/");
    if let Some(abs) = normalized.strip_prefix('/') {
        return abs.to_string();
    }
    let mut parts: Vec<&str> = folder.split('/').collect();
    for seg in normalized.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

/// 슬라이드 XML → 텍스트. 문단은 줄바꿈으로, 표는 `| 칸 | 칸 |` 행으로 (해석은 `ooxml_text`).
/// RC5-14(실행 QA 5차): 한 문단 안의 run(굵게 + 보통 등)은 그대로 잇는다.
#[cfg(test)]
fn extract_slide_text(xml: &str) -> String {
    crate::ooxml_text::slide_text(xml, false).map(|(lines, _)| lines.join("\n")).unwrap_or_default()
}

/// pptx 슬라이드 텍스트 읽기.
pub fn ppt_read_text(path: &Path, slide: Option<usize>) -> OfficeResult {
    let entries = match read_zip(path) {
        Ok(e) => e,
        Err(e) => return OfficeResult::err(e),
    };
    let pres = match entries.get("ppt/presentation.xml") {
        Some(p) => p,
        None => return OfficeResult::err("not a valid pptx: missing ppt/presentation.xml"),
    };
    let rels = entries
        .get("ppt/_rels/presentation.xml.rels")
        .map(|s| s.as_str())
        .unwrap_or("");
    let slides = find_slides(pres, rels);
    // 없는 번호에 빈 목록을 주면 "빈 슬라이드" 로 읽힌다.
    if let Some(wanted) = slide.filter(|n| !(1..=slides.len()).contains(n)) {
        return OfficeResult::err(format!("slide {wanted} does not exist: this presentation has {} slide(s)", slides.len()));
    }
    let mut out = Vec::new();
    let mut merged = false;
    for (i, slide_path) in slides.iter().enumerate() {
        let num = i + 1;
        if let Some(s) = slide {
            if s != num {
                continue;
            }
        }
        let (text, joined) = slide_content(&entries, slide_path);
        merged |= joined;
        // speaker notes.
        let notes = notes_part(&entries, slide_path)
            .and_then(|part| entries.get(&part))
            .map(|xml| match crate::ooxml_text::slide_text(xml, true) {
                Ok((lines, _)) => lines.join("\n"),
                Err(_) => "[speaker notes could not be read: damaged]".to_string(),
            })
            .unwrap_or_default();
        out.push(json!({
            "slide": num,
            "text": text,
            "notes": notes,
        }));
    }
    let mut result = json!({
        "path": path.to_string_lossy().to_string(),
        "slides": out,
    });
    if merged {
        result["note"] = json!(crate::ooxml_text::MERGE_LEGEND);
    }
    OfficeResult::ok(result)
}

/// TOOL-07: 슬라이드의 노트 파트 — 노트 파일 번호는 슬라이드 번호와 무관하므로 슬라이드의 rels 를 따라간다.
fn notes_part(entries: &HashMap<String, String>, slide_path: &str) -> Option<String> {
    let (folder, file) = slide_path.rsplit_once('/')?;
    let rels = entries.get(&format!("{folder}/_rels/{file}.rels"))?;
    crate::xlsx::relationships(rels)
        .into_iter()
        .find(|(_, kind, _)| kind.ends_with("/notesSlide"))
        .map(|(_, _, target)| resolve_rel_target(folder, &target))
}

/// `ppt_create` 의 슬라이드 필드 — 도구 스키마(`tools.rs`)와 같은 목록.
pub const PPT_SLIDE_FIELDS: [&str; 4] = ["title", "bullets", "body", "table"];

/// 새 pptx 생성.
pub fn ppt_create(path: &Path, slides: &Value) -> OfficeResult {
    if std::fs::symlink_metadata(path).is_ok() {
        return OfficeResult::err(format!("file already exists: {}", path.display()));
    }
    if let Err(e) = require_extension(path, "ppt_create", "pptx") {
        return OfficeResult::err(e);
    }
    let slides_arr = match slides.as_array() {
        Some(a) => a,
        None => return OfficeResult::err("slides must be an array"),
    };
    // 슬라이드 XML 생성 — 한 장에 안 들어가는 내용은 다음 장으로 넘긴다(`ppt_layout`).
    let deck = match crate::ppt_layout::build(slides_arr) {
        Ok(deck) => deck,
        Err(e) => return OfficeResult::err(e),
    };
    let slide_xmls = deck.slides;
    // presentation.xml.
    let mut sld_ids = String::new();
    for i in 0..slide_xmls.len() {
        sld_ids.push_str(&format!(
            "<p:sldId id=\"{}\" r:id=\"rId{}\"/>",
            256 + i,
            i + 1
        ));
    }
    let pres = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:presentation xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:sldMasterIdLst><p:sldMasterId id=\"2147483648\" r:id=\"rId100\"/></p:sldMasterIdLst><p:sldIdLst>{}</p:sldIdLst><p:sldSz cx=\"12192000\" cy=\"6858000\"/><p:notesSz cx=\"6858000\" cy=\"9144000\"/></p:presentation>",
        sld_ids
    );
    // presentation rels.
    let mut pres_rels = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId100\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster\" Target=\"slideMasters/slideMaster1.xml\"/>",
    );
    for i in 0..slide_xmls.len() {
        pres_rels.push_str(&format!(
            "<Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide\" Target=\"slides/slide{}.xml\"/>",
            i + 1,
            i + 1
        ));
    }
    pres_rels.push_str("</Relationships>");
    // slideMaster (layout 목록 · txStyles 포함).
    let master = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sldMaster xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"0\" cy=\"0\"/><a:chOff x=\"0\" y=\"0\"/><a:chExt cx=\"0\" cy=\"0\"/></a:xfrm></p:grpSpPr></p:spTree></p:cSld><p:clrMap bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" accent1=\"accent1\" accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" accent5=\"accent5\" accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"/><p:sldLayoutIdLst><p:sldLayoutId id=\"2147483649\" r:id=\"rId1\"/></p:sldLayoutIdLst><p:txStyles><p:titleStyle/><p:bodyStyle/><p:otherStyle/></p:txStyles></p:sldMaster>";
    let master_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout\" Target=\"../slideLayouts/slideLayout1.xml\"/><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme\" Target=\"../theme/theme1.xml\"/></Relationships>";
    // slideLayout.
    let layout = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sldLayout xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" type=\"blank\"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"0\" cy=\"0\"/><a:chOff x=\"0\" y=\"0\"/><a:chExt cx=\"0\" cy=\"0\"/></a:xfrm></p:grpSpPr></p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>";
    let layout_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster\" Target=\"../slideMasters/slideMaster1.xml\"/></Relationships>";
    // theme.
    let theme = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<a:theme xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" name=\"Theme\"><a:themeElements><a:clrScheme name=\"Office\"><a:dk1><a:sysClr val=\"windowText\" lastClr=\"000000\"/></a:dk1><a:lt1><a:sysClr val=\"window\" lastClr=\"FFFFFF\"/></a:lt1><a:dk2><a:srgbClr val=\"44546A\"/></a:dk2><a:lt2><a:srgbClr val=\"E7E6E6\"/></a:lt2><a:accent1><a:srgbClr val=\"4472C4\"/></a:accent1><a:accent2><a:srgbClr val=\"ED7D31\"/></a:accent2><a:accent3><a:srgbClr val=\"A5A5A5\"/></a:accent3><a:accent4><a:srgbClr val=\"FFC000\"/></a:accent4><a:accent5><a:srgbClr val=\"5B9BD5\"/></a:accent5><a:accent6><a:srgbClr val=\"70AD47\"/></a:accent6><a:hlink><a:srgbClr val=\"0563C1\"/></a:hlink><a:folHlink><a:srgbClr val=\"954F72\"/></a:folHlink></a:clrScheme><a:fontScheme name=\"Office\"><a:majorFont><a:latin typeface=\"Calibri Light\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/></a:majorFont><a:minorFont><a:latin typeface=\"Calibri\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/></a:minorFont></a:fontScheme><a:fmtScheme name=\"Office\"><a:fillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:fillStyleLst><a:lnStyleLst><a:ln w=\"6350\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln><a:ln w=\"12700\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln><a:ln w=\"19050\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln></a:lnStyleLst><a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst><a:bgFillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>";
    // 슬라이드 rels.
    let mut entries: HashMap<String, String> = HashMap::new();
    // [Content_Types].xml.
    let mut ct = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/ppt/presentation.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml\"/><Override PartName=\"/ppt/slideMasters/slideMaster1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml\"/><Override PartName=\"/ppt/slideLayouts/slideLayout1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml\"/><Override PartName=\"/ppt/theme/theme1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.theme+xml\"/>",
    );
    for i in 0..slide_xmls.len() {
        ct.push_str(&format!(
            "<Override PartName=\"/ppt/slides/slide{}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slide+xml\"/>",
            i + 1
        ));
    }
    ct.push_str("</Types>");
    entries.insert("[Content_Types].xml".into(), ct);
    entries.insert(
        "_rels/.rels".into(),
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"ppt/presentation.xml\"/></Relationships>".into(),
    );
    entries.insert("ppt/presentation.xml".into(), pres);
    entries.insert("ppt/_rels/presentation.xml.rels".into(), pres_rels);
    entries.insert("ppt/slideMasters/slideMaster1.xml".into(), master.into());
    entries.insert("ppt/slideMasters/_rels/slideMaster1.xml.rels".into(), master_rels.into());
    entries.insert("ppt/slideLayouts/slideLayout1.xml".into(), layout.into());
    entries.insert("ppt/slideLayouts/_rels/slideLayout1.xml.rels".into(), layout_rels.into());
    entries.insert("ppt/theme/theme1.xml".into(), theme.into());
    for (i, xml) in slide_xmls.iter().enumerate() {
        entries.insert(
            format!("ppt/slides/slide{}.xml", i + 1),
            xml.clone(),
        );
        entries.insert(
            format!("ppt/slides/_rels/slide{}.xml.rels", i + 1),
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout\" Target=\"../slideLayouts/slideLayout1.xml\"/></Relationships>".into(),
        );
    }
    match write_zip(path, &entries) {
        Ok(()) => {
            let mut value = json!({
                "path": path.to_string_lossy().to_string(),
                "slides": slide_xmls.len(),
            });
            if !deck.warnings.is_empty() {
                value["warnings"] = json!(deck.warnings);
            }
            if !deck.split.is_empty() {
                value["split"] = json!(deck.split);
                value["note"] = json!("Content that did not fit was moved to further slides with the same title. Tell the user.");
            }
            OfficeResult::ok(value)
        }
        Err(e) => OfficeResult::err(e),
    }
}

// ---------------------------------------------------------------- XML 헬퍼

fn escape_xml(s: &str) -> String {
    // XML 1.0 이 담을 수 없는 제어 문자가 섞이면 문서가 열리지 않는다.
    crate::xlsx::escape_text(s)
}

#[cfg(test)]
fn unescape_xml(s: &str) -> String {
    crate::xlsx::decode_text(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("connect-office-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        dir.join(name)
    }

    #[test]
    fn col_letter_roundtrip() {
        assert_eq!(col_letter(1), "A");
        assert_eq!(col_letter(26), "Z");
        assert_eq!(col_letter(27), "AA");
        assert_eq!(col_letter(702), "ZZ");
        assert_eq!(col_letter(703), "AAA");
    }

    /// plan/41 Q-39: 읽을 수 없는 범위는 오류다 — A1 값을 `ok:true` 로 돌려주지 않는다.
    #[test]
    fn parse_range_rejects_what_it_cannot_read() {
        assert_eq!(parse_range("A1"), Ok(((1, 1), (1, 1))));
        assert_eq!(parse_range(" B2:C4 "), Ok(((2, 2), (3, 4))));
        assert!(parse_range("A1:INVALID").is_err());
        assert!(parse_range("Sheet1!A1:B5").is_err());
        assert!(parse_range("nonsense").is_err());
    }

    #[test]
    fn parse_ref_works() {
        assert_eq!(parse_ref("A1"), Some((1, 1)));
        assert_eq!(parse_ref("Z100"), Some((26, 100)));
        assert_eq!(parse_ref("AA5"), Some((27, 5)));
        assert_eq!(parse_ref("bad"), None);
        assert_eq!(parse_ref(""), None);
        // V-08: 과대 입력은 패닉·래핑 없이 None.
        assert_eq!(parse_ref("XFD1048576"), Some((16_384, 1_048_576)));
        assert_eq!(parse_ref("XFE1"), None);
        assert_eq!(parse_ref("A1048577"), None);
        assert_eq!(parse_ref("AAAAAAAAAAAAAAAAAAAA1"), None);
        assert_eq!(parse_ref("A999999999999999999999"), None);
    }

    #[test]
    fn excel_create_and_read_roundtrip() {
        let path = tmp("test.xlsx");
        let sheets = json!([
            {
                "name": "Sheet1",
                "rows": [
                    [{"type": "string", "value": "Name"}, {"type": "string", "value": "Age"}],
                    [{"type": "string", "value": "Alice"}, {"type": "number", "value": 30}],
                    [{"type": "string", "value": "Bob"}, {"type": "number", "value": 25}],
                ]
            }
        ]);
        let r = excel_create(&path, &sheets);
        assert!(r.ok, "create failed: {}", r.message);
        // describe.
        let d = excel_describe(&path);
        assert!(d.ok, "describe failed: {}", d.message);
        assert_eq!(d.value["sheets"][0]["name"], "Sheet1");
        assert_eq!(d.value["sheets"][0]["rows"], 3);
        assert_eq!(d.value["sheets"][0]["columns"], 2);
        // read.
        let rd = excel_read(&path, "Sheet1", "A1:B3");
        assert!(rd.ok, "read failed: {}", rd.message);
        let cells = rd.value["cells"].as_array().unwrap();
        assert!(cells.len() >= 4);
        let a1 = cells.iter().find(|c| c["ref"] == "A1").unwrap();
        assert_eq!(a1["value"], "Name");
        let b2 = cells.iter().find(|c| c["ref"] == "B2").unwrap();
        assert_eq!(b2["value"], "30");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn excel_edit_cells_works() {
        let path = tmp("edit.xlsx");
        let sheets = json!([
            {
                "name": "S",
                "rows": [
                    [{"type": "string", "value": "orig"}],
                ]
            }
        ]);
        let _ = excel_create(&path, &sheets);
        let edits = json!([
            {"cell": "A1", "type": "string", "value": "changed"},
            {"cell": "A2", "type": "number", "value": 42},
        ]);
        let r = excel_edit_cells(&path, "S", &edits);
        assert!(r.ok, "edit failed: {}", r.message);
        let rd = excel_read(&path, "S", "A1:A2");
        assert!(rd.ok);
        let cells = rd.value["cells"].as_array().unwrap();
        let a1 = cells.iter().find(|c| c["ref"] == "A1").unwrap();
        assert_eq!(a1["value"], "changed");
        let a2 = cells.iter().find(|c| c["ref"] == "A2").unwrap();
        assert_eq!(a2["value"], "42");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn excel_create_refuses_existing() {
        let path = tmp("exist.xlsx");
        let _ = std::fs::write(&path, b"not a zip");
        let sheets = json!([{"name": "S", "rows": []}]);
        let r = excel_create(&path, &sheets);
        assert!(!r.ok);
        assert!(r.message.contains("already exists"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn excel_create_refuses_a_sheet_name_excel_cannot_open() {
        // 13차 QA BUG-108: 시트 이름의 금지 문자를 검증하지 않아 openpyxl 조차 열지 못하는 파일이 생겼다.
        for bad in ["a/b", "a\\b", "a?b", "a*b", "a[b]", "a:b", "'leading", "trailing'", &"x".repeat(32)] {
            let path = tmp(&format!("badname-{:x}.xlsx", {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                bad.hash(&mut h);
                h.finish()
            }));
            let _ = std::fs::remove_file(&path);
            let sheets = json!([{ "name": bad, "rows": [[1]] }]);
            let r = excel_create(&path, &sheets);
            assert!(!r.ok, "'{bad}' should have been refused");
            assert!(!path.exists(), "'{bad}' must not create a file");
        }
        // 31자까지는 허용하고, 이름을 아예 생략하거나 빈 글자를 주면 기본 이름을 쓴다.
        let path = tmp("goodname.xlsx");
        let _ = std::fs::remove_file(&path);
        let sheets = json!([{ "name": "x".repeat(31), "rows": [[1]] }]);
        let r = excel_create(&path, &sheets);
        assert!(r.ok, "{}", r.message);
        let _ = std::fs::remove_file(&path);

        let path2 = tmp("emptyname.xlsx");
        let _ = std::fs::remove_file(&path2);
        let r2 = excel_create(&path2, &json!([{ "name": "", "rows": [[1]] }]));
        assert!(r2.ok, "{}", r2.message);
        let _ = std::fs::remove_file(&path2);
    }

    #[test]
    fn ppt_create_and_read_roundtrip() {
        let path = tmp("test.pptx");
        let slides = json!([
            {
                "title": "Slide 1",
                "bullets": ["Point A", "Point B"],
                "notes": "Speaker note here"
            },
            {
                "title": "Slide 2",
                "bullets": ["Point C"]
            }
        ]);
        let r = ppt_create(&path, &slides);
        assert!(r.ok, "create failed: {}", r.message);
        // describe.
        let d = ppt_describe(&path);
        assert!(d.ok, "describe failed: {}", d.message);
        assert_eq!(d.value["slides"].as_array().unwrap().len(), 2);
        assert!(d.value["slides"][0]["text"].as_str().unwrap().contains("Slide 1"));
        // read text.
        let rt = ppt_read_text(&path, None);
        assert!(rt.ok, "read failed: {}", rt.message);
        let s1 = &rt.value["slides"][0];
        assert!(s1["text"].as_str().unwrap().contains("Point A"));
        assert!(s1["text"].as_str().unwrap().contains("Point B"));
        // single slide.
        let rt2 = ppt_read_text(&path, Some(2));
        assert!(rt2.ok);
        assert_eq!(rt2.value["slides"].as_array().unwrap().len(), 1);
        assert!(rt2.value["slides"][0]["text"].as_str().unwrap().contains("Point C"));
        let _ = std::fs::remove_file(&path);
    }

    /// RC5-14(실행 QA 5차): 문단은 줄바꿈으로 나뉘어 읽히고, `body` 는 파일에 들어가며,
    /// 지원하지 않는 필드는 말없이 버리지 않고 경고로 알린다.
    #[test]
    fn rc5_14_paragraph_breaks_survive_and_body_is_written() {
        let path = tmp("rc5-14.pptx");
        let slides = json!([
            { "title": "제목", "bullets": ["a", "b"] },
            { "title": "T2", "body": "x\ny", "notes": "speaker" },
            { "table": { "headers": ["H1", "H2"], "rows": [["c1", "c2"]] } }
        ]);
        let r = ppt_create(&path, &slides);
        assert!(r.ok, "{}", r.message);
        let warnings = r.value["warnings"].as_array().cloned().unwrap_or_default();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].as_str().unwrap().contains("'notes'"));
        let rt = ppt_read_text(&path, None);
        assert!(rt.ok, "{}", rt.message);
        assert_eq!(rt.value["slides"][0]["text"], "제목\na\nb");
        assert_eq!(rt.value["slides"][1]["text"], "T2\nx\ny");
        assert_eq!(rt.value["slides"][2]["text"], "| H1 | H2 |\n| c1 | c2 |");
        let _ = std::fs::remove_file(&path);
        // 한 문단 안의 여러 run 은 붙여 읽는다(굵게 + 보통).
        let xml = "<a:p><a:r><a:t>Hello </a:t></a:r><a:r><a:rPr b=\"1\"/><a:t xml:space=\"preserve\">World</a:t></a:r></a:p><a:p><a:pPr/><a:r><a:t>Next</a:t></a:r></a:p>";
        assert_eq!(extract_slide_text(xml), "Hello World\nNext");
    }

    /// Q-07 — 절대 · `./` · `../` 표기의 슬라이드 대상도 풀고, 표의 숫자 · 불규칙 행도 잃지 않는다.
    #[test]
    fn q07_ppt_targets_resolve_and_table_cells_survive() {
        assert_eq!(resolve_ppt_rel_target("slides/slide1.xml"), "ppt/slides/slide1.xml");
        assert_eq!(resolve_ppt_rel_target("./slides/slide1.xml"), "ppt/slides/slide1.xml");
        assert_eq!(resolve_ppt_rel_target("/ppt/slides/slide1.xml"), "ppt/slides/slide1.xml");
        assert_eq!(resolve_ppt_rel_target("..\\ppt\\slides\\slide1.xml"), "ppt/slides/slide1.xml");
        let path = tmp("q07.pptx");
        let slides = json!([{ "table": { "rows": [["이름", "수량"], ["사과", 3], ["배", true, "extra"]] } }]);
        let r = ppt_create(&path, &slides);
        assert!(r.ok, "{}", r.message);
        // 대상을 절대 표기로 바꿔 써도 읽힌다.
        let mut entries = read_zip(&path).unwrap();
        let rels = entries.get("ppt/_rels/presentation.xml.rels").cloned().unwrap();
        entries.insert("ppt/_rels/presentation.xml.rels".to_string(), rels.replace("Target=\"slides/", "Target=\"/ppt/slides/"));
        let abs = tmp("q07-abs.pptx");
        let _ = std::fs::remove_file(&abs);
        write_zip(&abs, &entries).unwrap();
        let rt = ppt_read_text(&abs, None);
        assert!(rt.ok, "{}", rt.message);
        let text = rt.value["slides"][0]["text"].as_str().unwrap().to_string();
        for want in ["이름", "수량", "사과", "3", "배", "true", "extra"] {
            assert!(text.contains(want), "{want} missing in {text:?}");
        }
        let xml = entries.get("ppt/slides/slide1.xml").unwrap();
        assert_eq!(xml.matches("<a:gridCol").count(), 3, "grid columns follow the widest row");
        assert_eq!(xml.matches("<a:tc>").count(), 9, "every row is padded to the same width");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&abs);
    }

    /// TOOL-07: 노트 파일 번호는 슬라이드 번호가 아니다 — 슬라이드의 rels 가 가리키는 노트를 읽는다.
    #[test]
    fn tool07_speaker_notes_follow_the_slide_relationship() {
        let path = tmp("tool07.pptx");
        let _ = std::fs::remove_file(&path);
        let r = ppt_create(&path, &json!([{ "title": "one" }, { "title": "two" }, { "title": "three" }]));
        assert!(r.ok, "{}", r.message);
        let mut entries = read_zip(&path).unwrap();
        entries.insert(
            "ppt/notesSlides/notesSlide1.xml".into(),
            "<p:notes><a:p><a:r><a:t>third slide note</a:t></a:r></a:p></p:notes>".into(),
        );
        entries.insert(
            "ppt/slides/_rels/slide3.xml.rels".into(),
            "<Relationships><Relationship Id=\"rId9\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide\" Target=\"../notesSlides/notesSlide1.xml\"/></Relationships>".into(),
        );
        let noted = tmp("tool07-notes.pptx");
        let _ = std::fs::remove_file(&noted);
        write_zip(&noted, &entries).unwrap();
        let read = ppt_read_text(&noted, None);
        assert!(read.ok, "{}", read.message);
        let notes: Vec<&str> = read.value["slides"].as_array().unwrap().iter().map(|s| s["notes"].as_str().unwrap()).collect();
        assert_eq!(notes, ["", "", "third slide note"]);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&noted);
    }

    #[test]
    fn ppt_create_refuses_existing() {
        let path = tmp("exist.pptx");
        let _ = std::fs::write(&path, b"not a zip");
        let slides = json!([{"title": "T"}]);
        let r = ppt_create(&path, &slides);
        assert!(!r.ok);
        assert!(r.message.contains("already exists"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn xml_escape_unescape() {
        assert_eq!(escape_xml("a<b>&\"'"), "a&lt;b&gt;&amp;&quot;&apos;");
        assert_eq!(unescape_xml("a&lt;b&gt;&amp;&quot;&apos;"), "a<b>&\"'");
    }

    #[test]
    fn r16_excel_create_rejects_missing_rows_and_unknown_data_key() {
        let missing_rows_path = tmp("r16-missing-rows.xlsx");
        let r1 = excel_create(&missing_rows_path, &json!([{ "name": "Sheet1" }]));
        assert!(!r1.ok, "missing rows must be rejected");
        assert!(!missing_rows_path.exists());

        let data_key_path = tmp("r16-data-key.xlsx");
        let r2 = excel_create(
            &data_key_path,
            &json!([{ "name": "Sheet1", "data": [["A1", "B1"]] }]),
        );
        assert!(!r2.ok, "unknown sheets[].data key must be rejected");
        assert!(!data_key_path.exists());

        let valid_path = tmp("r16-valid.xlsx");
        let r3 = excel_create(
            &valid_path,
            &json!([{ "name": "Sheet1", "rows": [[{"type": "string", "value": "OK"}]] }]),
        );
        assert!(r3.ok, "valid rows should succeed: {}", r3.message);
        let _ = std::fs::remove_file(&valid_path);
    }

    #[test]
    fn excel_empty_range_reads_all_and_ppt_has_ooxml_shapes() {
        let xlsx = tmp("full-range.xlsx");
        let sheets = json!([{
            "name": "Data",
            "rows": [
                [{"type": "string", "value": "HeaderA"}, {"type": "string", "value": "HeaderB"}],
                [{"type": "string", "value": "R2"}, {"type": "number", "value": 99}],
                [{"type": "string", "value": "R3"}, {"type": "boolean", "value": true}],
            ]
        }]);
        assert!(excel_create(&xlsx, &sheets).ok);
        let rd = excel_read(&xlsx, "Data", "");
        assert!(rd.ok, "{}", rd.message);
        assert!(rd.value["cells"].as_array().unwrap().len() >= 6);
        let _ = std::fs::remove_file(&xlsx);

        let pptx = tmp("ooxml-shapes.pptx");
        let slides = json!([{
            "title": "제목",
            "bullets": ["항목 1", "항목 2"],
            "table": { "headers": ["열1", "열2"], "rows": [["A", "B"]] }
        }]);
        let pr = ppt_create(&pptx, &slides);
        assert!(pr.ok, "{}", pr.message);
        let f = std::fs::File::open(&pptx).unwrap();
        let mut zip = zip::ZipArchive::new(f).unwrap();
        let mut s1 = String::new();
        std::io::Read::read_to_string(&mut zip.by_name("ppt/slides/slide1.xml").unwrap(), &mut s1).unwrap();
        assert!(s1.contains("<p:nvSpPr>") && s1.contains("<p:spPr>") && s1.contains("<p:nvGraphicFramePr>"));
        let _ = std::fs::remove_file(&pptx);
    }
}

#[cfg(test)]
mod default_sheet_tests {
    use super::*;

    #[test]
    fn excel_read_without_a_sheet_reads_the_first_one() {
        let dir = std::env::temp_dir().join(format!("cc-xlsx-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("book.xlsx");
        let created = excel_create(&path, &serde_json::json!([
            { "name": "첫시트", "rows": [["가", 1]] },
            { "name": "둘째", "rows": [["나", 2]] }
        ]));
        assert!(created.ok, "{:?}", created.message);
        let read = excel_read(&path, "", "");
        assert!(read.ok, "{:?}", read.message);
        assert_eq!(read.value["sheet"], "첫시트");
        assert_eq!(read.value["sheets"], serde_json::json!(["첫시트", "둘째"]));
        assert_eq!(read.value["cells"][0]["value"], "가");
        let missing = excel_read(&path, "없음", "");
        assert!(missing.message.contains("첫시트"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

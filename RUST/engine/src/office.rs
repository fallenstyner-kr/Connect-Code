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

/// ZIP 아카이브를 읽는다 — 경로 → 내용(문자열) 맵.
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

/// ZIP 아카이브를 쓴다 — 내용 맵 → 파일.
fn write_zip(path: &Path, entries: &HashMap<String, String>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    use std::io::Write;
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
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
        } else if c.is_ascii_digit() {
            seen_digit = true;
            row = row * 10 + (c as usize - '0' as usize);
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
    // 시트 — 이름 + rId. (속성 순서 두 경우 모두 처리)
    let sheets: Vec<(String, String)> =
        regex::Regex::new(
            r#"<sheet [^>]*?name="([^"]*)"[^>]*?r:id="([^"]*)"[^>]*?/>|<sheet [^>]*?r:id="([^"]*)"[^>]*?name="([^"]*)"[^>]*?/>"#,
        )
        .ok()
        .map(|re| {
            re.captures_iter(wb)
                .filter_map(|c| {
                    // 그룹 1,2 = name-first / 그룹 3,4 = rId-first.
                    let name = c.get(1).or_else(|| c.get(4))?.as_str().to_string();
                    let rid = c.get(2).or_else(|| c.get(3))?.as_str().to_string();
                    Some((name, rid))
                })
                .collect()
        })
        .unwrap_or_default();
    // rId → 타겟. (속성 순서 두 경우 모두 처리)
    let rel_map: HashMap<String, String> =
        regex::Regex::new(
            r#"<Relationship [^>]*?Id="([^"]*)"[^>]*?Target="([^"]*)"[^>]*?/>|<Relationship [^>]*?Target="([^"]*)"[^>]*?Id="([^"]*)"[^>]*?/>"#,
        )
        .ok()
        .map(|re| {
            re.captures_iter(rels)
                .filter_map(|c| {
                    let id = c.get(1).or_else(|| c.get(4))?.as_str().to_string();
                    let target = c.get(2).or_else(|| c.get(3))?.as_str().to_string();
                    Some((id, target))
                })
                .collect()
        })
        .unwrap_or_default();
    let mut out = Vec::new();
    for (name, rid) in &sheets {
        let target = rel_map.get(rid).cloned().unwrap_or_else(|| {
            format!("worksheets/sheet{}.xml", out.len() + 1)
        });
        let sheet_path = if target.starts_with('/') {
            format!("xl{}", target)
        } else {
            format!("xl/{}", target.trim_start_matches('/'))
        };
        let (rows, cols) = sheet_extent(entries.get(&sheet_path).map(|s| s.as_str()).unwrap_or(""));
        out.push(json!({ "name": name, "rows": rows, "columns": cols }));
    }
    OfficeResult::ok(json!({
        "path": path.to_string_lossy().to_string(),
        "sheets": out,
    }))
}

/// 시트 XML → (최대 행, 최대 열).
fn sheet_extent(sheet_xml: &str) -> (usize, usize) {
    let re = regex::Regex::new(r#"<c r="([A-Z]+)(\d+)""#).ok();
    let mut max_row = 0usize;
    let mut max_col = 0usize;
    if let Some(re) = re {
        for c in re.captures_iter(sheet_xml) {
            let col = c.get(1).and_then(|m| col_from_letters(m.as_str())).unwrap_or(0);
            let row: usize = c.get(2).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
            max_row = max_row.max(row);
            max_col = max_col.max(col);
        }
    }
    (max_row, max_col)
}

fn col_from_letters(s: &str) -> Option<usize> {
    let mut col = 0usize;
    for c in s.chars() {
        if !c.is_ascii_alphabetic() {
            return None;
        }
        col = col * 26 + (c.to_ascii_uppercase() as usize - 'A' as usize + 1);
    }
    Some(col)
}

/// xlsx 셀 읽기 — 범위 → 값 목록.
pub fn excel_read(path: &Path, sheet: &str, range: &str) -> OfficeResult {
    let entries = match read_zip(path) {
        Ok(e) => e,
        Err(e) => return OfficeResult::err(e),
    };
    // 시트 이름 → 경로.
    let sheet_path = match find_sheet_path(&entries, sheet) {
        Some(p) => p,
        None => return OfficeResult::err(format!("sheet not found: {sheet}")),
    };
    let sheet_xml = match entries.get(&sheet_path) {
        Some(s) => s.clone(),
        None => return OfficeResult::err(format!("sheet file missing: {sheet_path}")),
    };
    let shared = load_shared_strings(&entries);
    // 범위 파싱 — "A1" 또는 "A1:C50".
    let (start, end) = parse_range(range);
    let (sc, sr) = start;
    let (ec, er) = end;
    let cells = parse_cells(&sheet_xml, &shared);
    let mut out: Vec<Value> = Vec::new();
    for (col, row, value) in &cells {
        if *col < sc || *col > ec || *row < sr || *row > er {
            continue;
        }
        if value.is_empty() {
            continue;
        }
        out.push(json!({
            "ref": make_ref(*col, *row),
            "value": value,
        }));
    }
    OfficeResult::ok(json!({
        "path": path.to_string_lossy().to_string(),
        "sheet": sheet,
        "range": range,
        "cells": out,
    }))
}

/// 시트 이름 → xl/worksheets/sheetN.xml.
fn find_sheet_path(entries: &HashMap<String, String>, sheet: &str) -> Option<String> {
    let wb = entries.get("xl/workbook.xml")?;
    let rels = entries
        .get("xl/_rels/workbook.xml.rels")
        .map(|s| s.as_str())
        .unwrap_or("");
    let sheet_re = regex::Regex::new(
        r#"<sheet [^>]*?name="([^"]*)"[^>]*?r:id="([^"]*)"[^>]*?/>|<sheet [^>]*?r:id="([^"]*)"[^>]*?name="([^"]*)"[^>]*?/>"#,
    )
    .ok()?;
    let rel_re = regex::Regex::new(
        r#"<Relationship [^>]*?Id="([^"]*)"[^>]*?Target="([^"]*)"[^>]*?/>|<Relationship [^>]*?Target="([^"]*)"[^>]*?Id="([^"]*)"[^>]*?/>"#,
    )
    .ok()?;
    let rel_map: HashMap<String, String> = rel_re
        .captures_iter(rels)
        .filter_map(|c| {
            Some((
                c.get(1).or_else(|| c.get(4))?.as_str().to_string(),
                c.get(2).or_else(|| c.get(3))?.as_str().to_string(),
            ))
        })
        .collect();
    for c in sheet_re.captures_iter(wb) {
        let name = c.get(1).or_else(|| c.get(4))?.as_str();
        if name == sheet {
            let rid = c.get(2).or_else(|| c.get(3))?.as_str().to_string();
            let target = rel_map.get(&rid).cloned().unwrap_or_else(|| {
                format!("worksheets/sheet1.xml")
            });
            return Some(if target.starts_with('/') {
                format!("xl{}", target)
            } else {
                format!("xl/{}", target.trim_start_matches('/'))
            });
        }
    }
    None
}

/// sharedStrings.xml → 문자열 목록.
fn load_shared_strings(entries: &HashMap<String, String>) -> Vec<String> {
    let Some(xml) = entries.get("xl/sharedStrings.xml") else {
        return Vec::new();
    };
    let re = regex::Regex::new(r#"(?s)<si>(.*?)</si>"#).ok();
    let Some(re) = re else {
        return Vec::new();
    };
    re.captures_iter(xml)
        .filter_map(|c| {
            let inner = c.get(1)?.as_str();
            // <t>…</t> — 여러 개일 수 있음(리치 텍스트).
            let t_re = regex::Regex::new(r#"(?s)<t[^>]*>(.*?)</t>"#).ok()?;
            let mut s = String::new();
            for t in t_re.captures_iter(inner) {
                s.push_str(t.get(1)?.as_str());
            }
            Some(unescape_xml(&s))
        })
        .collect()
}

/// 셀 목록 — (열, 행, 값).
fn parse_cells(sheet_xml: &str, shared: &[String]) -> Vec<(usize, usize, String)> {
    let re = regex::Regex::new(r#"<c r="([A-Z]+)(\d+)"([^>]*)>(.*?)</c>|<c r="([A-Z]+)(\d+)"([^>]*)/>"#)
        .ok();
    let Some(re) = re else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for c in re.captures_iter(sheet_xml) {
        // self-closing (<c …/>) vs paired (<c …>…</c>).
        let (col_s, row_s, attrs, body) = if c.get(1).is_some() {
            (
                c.get(1).unwrap().as_str(),
                c.get(2).unwrap().as_str(),
                c.get(3).unwrap().as_str(),
                c.get(4).unwrap().as_str(),
            )
        } else {
            (
                c.get(5).unwrap().as_str(),
                c.get(6).unwrap().as_str(),
                c.get(7).unwrap().as_str(),
                "",
            )
        };
        let col = col_from_letters(col_s).unwrap_or(0);
        let row: usize = row_s.parse().unwrap_or(0);
        let t = regex::Regex::new(r#"t="([^"]*)""#)
            .ok()
            .and_then(|re| re.captures(attrs).map(|m| m.get(1).unwrap().as_str().to_string()))
            .unwrap_or_default();
        let v_re = regex::Regex::new(r#"(?s)<v>(.*?)</v>"#).ok();
        let v = v_re
            .as_ref()
            .and_then(|re| re.captures(body))
            .map(|m| m.get(1).unwrap().as_str().to_string());
        let t_re = regex::Regex::new(r#"(?s)<t[^>]*>(.*?)</t>"#).ok();
        let t_val = t_re
            .as_ref()
            .and_then(|re| re.captures(body))
            .map(|m| m.get(1).unwrap().as_str().to_string());
        let value = match t.as_str() {
            "s" => v
                .as_ref()
                .and_then(|v| v.parse::<usize>().ok())
                .and_then(|i| shared.get(i).cloned())
                .unwrap_or_default(),
            "inlineStr" => t_val.unwrap_or_default(),
            "b" => match v.as_deref() {
                Some("1") => "true".into(),
                Some("0") => "false".into(),
                _ => v.unwrap_or_default(),
            },
            _ => v.unwrap_or_default(),
        };
        out.push((col, row, value));
    }
    out
}

/// "A1" 또는 "A1:C50" → ((열,행), (열,행)).
fn parse_range(range: &str) -> ((usize, usize), (usize, usize)) {
    let range = range.trim();
    if let Some((a, b)) = range.split_once(':') {
        let start = parse_ref(a).unwrap_or((1, 1));
        let end = parse_ref(b).unwrap_or((1, 1));
        (start, end)
    } else {
        let r = parse_ref(range).unwrap_or((1, 1));
        (r, r)
    }
}

// ---------------------------------------------------------------- xlsx 쓰기

/// 새 xlsx 생성.
pub fn excel_create(path: &Path, sheets: &Value) -> OfficeResult {
    if path.exists() {
        return OfficeResult::err(format!("file already exists: {}", path.display()));
    }
    let sheets_arr = match sheets.as_array() {
        Some(a) => a,
        None => return OfficeResult::err("sheets must be an array"),
    };
    if sheets_arr.is_empty() {
        return OfficeResult::err("sheets must not be empty");
    }
    // sharedStrings — 모든 문자열 수집.
    let mut shared: Vec<String> = Vec::new();
    let mut shared_index: HashMap<String, usize> = HashMap::new();
    for sh in sheets_arr {
        for row in sh.get("rows").and_then(|r| r.as_array()).into_iter().flatten() {
            for cell in row.as_array().into_iter().flatten() {
                if cell["type"] == "string" {
                    let v = cell["value"].as_str().unwrap_or("").to_string();
                    if !shared_index.contains_key(&v) {
                        shared_index.insert(v.clone(), shared.len());
                        shared.push(v);
                    }
                }
            }
        }
    }
    // sharedStrings.xml.
    let mut ss = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<sst xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" count=\"0\" uniqueCount=\"0\">",
    );
    for s in &shared {
        ss.push_str(&format!("<si><t xml:space=\"preserve\">{}</t></si>", escape_xml(s)));
    }
    ss.push_str("</sst>");
    // 시트 XML.
    let mut sheet_xmls: Vec<String> = Vec::new();
    let mut wb_sheets = String::new();
    for (i, sh) in sheets_arr.iter().enumerate() {
        let name = sh["name"].as_str().unwrap_or("Sheet1");
        let mut xml = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheetData>",
        );
        for (r, row) in sh
            .get("rows")
            .and_then(|r| r.as_array())
            .into_iter()
            .flatten()
            .enumerate()
        {
            xml.push_str(&format!("<row r=\"{}\">", r + 1));
            for (c, cell) in row.as_array().into_iter().flatten().enumerate() {
                let ref_ = make_ref(c + 1, r + 1);
                match cell["type"].as_str().unwrap_or("blank") {
                    "string" => {
                        let v = cell["value"].as_str().unwrap_or("");
                        let idx = shared_index.get(v).copied().unwrap_or(0);
                        xml.push_str(&format!(
                            "<c r=\"{ref_}\" t=\"s\"><v>{idx}</v></c>"
                        ));
                    }
                    "number" => {
                        let v = cell["value"].as_i64().or_else(|| cell["value"].as_u64().map(|v| v as i64));
                        if let Some(n) = v {
                            xml.push_str(&format!("<c r=\"{ref_}\"><v>{n}</v></c>"));
                        }
                    }
                    "boolean" => {
                        let v = cell["value"].as_bool().unwrap_or(false);
                        xml.push_str(&format!(
                            "<c r=\"{ref_}\" t=\"b\"><v>{}</v></c>",
                            if v { 1 } else { 0 }
                        ));
                    }
                    _ => {}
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
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><sheets>{}</sheets></workbook>",
        wb_sheets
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
    rels.push_str("</Relationships>");
    // [Content_Types].xml.
    let mut ct = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main\"/>",
    );
    for i in 0..sheets_arr.len() {
        ct.push_str(&format!(
            "<Override PartName=\"/xl/worksheets/sheet{}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet\"/>",
            i + 1
        ));
    }
    ct.push_str(
        "<Override PartName=\"/xl/sharedStrings.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings\"/></Types>",
    );
    // root rels.
    let root_rels: String = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>".into();
    // 파일 작성.
    let mut entries: HashMap<String, String> = HashMap::new();
    entries.insert("[Content_Types].xml".into(), ct);
    entries.insert("_rels/.rels".into(), root_rels);
    entries.insert("xl/workbook.xml".into(), wb);
    entries.insert("xl/_rels/workbook.xml.rels".into(), rels);
    entries.insert("xl/sharedStrings.xml".into(), ss);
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

/// 기존 xlsx 셀 수정.
pub fn excel_edit_cells(path: &Path, sheet: &str, edits: &Value) -> OfficeResult {
    let entries = match read_zip(path) {
        Ok(e) => e,
        Err(e) => return OfficeResult::err(e),
    };
    let sheet_path = match find_sheet_path(&entries, sheet) {
        Some(p) => p,
        None => return OfficeResult::err(format!("sheet not found: {sheet}")),
    };
    let mut sheet_xml = match entries.get(&sheet_path) {
        Some(s) => s.clone(),
        None => return OfficeResult::err(format!("sheet file missing: {sheet_path}")),
    };
    let mut shared = load_shared_strings(&entries);
    let mut shared_index: HashMap<String, usize> = HashMap::new();
    for (i, s) in shared.iter().enumerate() {
        shared_index.insert(s.clone(), i);
    }
    let edits_arr = match edits.as_array() {
        Some(a) => a,
        None => return OfficeResult::err("edits must be an array"),
    };
    let mut removed_formulas: Vec<String> = Vec::new();
    for edit in edits_arr {
        let cell_ref = edit["cell"].as_str().unwrap_or("");
        let (col, row) = match parse_ref(cell_ref) {
            Some(r) => r,
            None => continue,
        };
        let ref_ = make_ref(col, row);
        let type_ = edit["type"].as_str().unwrap_or("blank");
        // 기존 셀 찾기.
        let cell_re = regex::Regex::new(&format!(r#"<c r="{ref_}"([^>]*)>(.*?)</c>|<c r="{ref_}"([^>]*)/>"#))
            .ok();
        if let Some(re) = cell_re {
            if let Some(c) = re.captures(&sheet_xml) {
                // formula 제거.
                let attrs = c.get(1).map(|m| m.as_str()).unwrap_or("");
                if attrs.contains("t=\"str\"") || sheet_xml.contains(&format!(r#"<c r="{ref_}" t="str">"#)) {
                    // formula 셀 — 제거.
                }
                // <f> 태그 있으면 formula.
                let body = c.get(2).map(|m| m.as_str()).unwrap_or("");
                if body.contains("<f>") {
                    removed_formulas.push(ref_.clone());
                }
                // 새 값으로 교체.
                let new_cell = build_cell(&ref_, type_, edit.get("value"), &mut shared, &mut shared_index);
                sheet_xml = re.replace(&sheet_xml, new_cell).to_string();
                continue;
            }
        }
        // 새 셀 — 행에 삽입.
        let new_cell = build_cell(&ref_, type_, edit.get("value"), &mut shared, &mut shared_index);
        insert_cell_into_row(&mut sheet_xml, row, &new_cell);
    }
    // sharedStrings 갱신.
    let mut ss = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<sst xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" count=\"0\" uniqueCount=\"0\">",
    );
    for s in &shared {
        ss.push_str(&format!("<si><t xml:space=\"preserve\">{}</t></si>", escape_xml(s)));
    }
    ss.push_str("</sst>");
    // 파일 재작성.
    let mut new_entries = entries;
    new_entries.insert(sheet_path, sheet_xml);
    new_entries.insert("xl/sharedStrings.xml".into(), ss);
    match write_zip(path, &new_entries) {
        Ok(()) => OfficeResult::ok(json!({
            "path": path.to_string_lossy().to_string(),
            "sheet": sheet,
            "edits": edits_arr.len(),
            "removedFormulas": removed_formulas,
        })),
        Err(e) => OfficeResult::err(e),
    }
}

/// 셀 XML 생성.
fn build_cell(
    ref_: &str,
    type_: &str,
    value: Option<&Value>,
    shared: &mut Vec<String>,
    shared_index: &mut HashMap<String, usize>,
) -> String {
    match type_ {
        "string" => {
            let v = value.and_then(|v| v.as_str()).unwrap_or("");
            if !shared_index.contains_key(v) {
                shared_index.insert(v.to_string(), shared.len());
                shared.push(v.to_string());
            }
            let idx = shared_index[v];
            format!("<c r=\"{ref_}\" t=\"s\"><v>{idx}</v></c>")
        }
        "number" => {
            let v = value
                .and_then(|v| v.as_i64())
                .or_else(|| value.and_then(|v| v.as_u64()).map(|v| v as i64))
                .unwrap_or(0);
            format!("<c r=\"{ref_}\"><v>{v}</v></c>")
        }
        "boolean" => {
            let v = value.and_then(|v| v.as_bool()).unwrap_or(false);
            format!(
                "<c r=\"{ref_}\" t=\"b\"><v>{}</v></c>",
                if v { 1 } else { 0 }
            )
        }
        _ => format!("<c r=\"{ref_}\"/>"),
    }
}

/// 행에 셀 삽입.
fn insert_cell_into_row(sheet_xml: &mut String, row: usize, cell: &str) {
    let row_re = regex::Regex::new(&format!(r#"<row r="{row}"[^>]*>"#)).ok();
    if let Some(re) = row_re {
        if let Some(c) = re.captures(sheet_xml) {
            let pos = c.get(0).unwrap().end();
            sheet_xml.insert_str(pos, cell);
            return;
        }
    }
    // 행 없음 — sheetData에 추가.
    let new_row = format!("<row r=\"{row}\">{cell}</row>");
    if let Some(pos) = sheet_xml.find("</sheetData>") {
        sheet_xml.insert_str(pos, &new_row);
    }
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
        let xml = entries.get(slide_path).map(|s| s.as_str()).unwrap_or("");
        let text = extract_slide_text(xml);
        let leading: String = text.chars().take(80).collect();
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
            Some(format!("ppt/{}", target.trim_start_matches('/')))
        })
        .collect()
}

/// 슬라이드 XML → 텍스트(모든 run + 테이블 셀).
fn extract_slide_text(xml: &str) -> String {
    let re = regex::Regex::new(r#"(?s)<a:t>(.*?)</a:t>"#).ok();
    let Some(re) = re else {
        return String::new();
    };
    re.captures_iter(xml)
        .map(|c| unescape_xml(c.get(1).unwrap().as_str()))
        .collect()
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
    let mut out = Vec::new();
    for (i, slide_path) in slides.iter().enumerate() {
        let num = i + 1;
        if let Some(s) = slide {
            if s != num {
                continue;
            }
        }
        let xml = entries.get(slide_path).map(|s| s.as_str()).unwrap_or("");
        let text = extract_slide_text(xml);
        // speaker notes.
        let notes_path = format!("ppt/notesSlides/notesSlide{}.xml", num);
        let notes = entries
            .get(&notes_path)
            .map(|s| extract_slide_text(s))
            .unwrap_or_default();
        out.push(json!({
            "slide": num,
            "text": text,
            "notes": notes,
        }));
    }
    OfficeResult::ok(json!({
        "path": path.to_string_lossy().to_string(),
        "slides": out,
    }))
}

/// 새 pptx 생성.
pub fn ppt_create(path: &Path, slides: &Value) -> OfficeResult {
    if path.exists() {
        return OfficeResult::err(format!("file already exists: {}", path.display()));
    }
    let slides_arr = match slides.as_array() {
        Some(a) => a,
        None => return OfficeResult::err("slides must be an array"),
    };
    // 슬라이드 XML 생성.
    let mut slide_xmls: Vec<String> = Vec::new();
    for sh in slides_arr {
        let title = sh["title"].as_str().unwrap_or("");
        let bullets: Vec<&str> = sh
            .get("bullets")
            .and_then(|b| b.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let table = sh.get("table").and_then(|t| t.get("rows")).and_then(|r| r.as_array());
        let mut sp_tree = String::new();
        // 제목.
        if !title.is_empty() {
            sp_tree.push_str(&format!(
                "<p:sp><p:txBody><a:bodyPr/><a:p><a:r><a:t>{}</a:t></a:r></a:p></p:txBody></p:sp>",
                escape_xml(title)
            ));
        }
        // 불릿.
        for b in &bullets {
            sp_tree.push_str(&format!(
                "<p:sp><p:txBody><a:bodyPr/><a:p><a:r><a:t>{}</a:t></a:r></a:p></p:txBody></p:sp>",
                escape_xml(b)
            ));
        }
        // 테이블.
        if let Some(rows) = table {
            let mut grid = String::new();
            let mut rows_xml = String::new();
            if let Some(first) = rows.first() {
                for _ in first.as_array().into_iter().flatten() {
                    grid.push_str("<a:gridCol w=\"100000\"/>");
                }
            }
            for (ri, row) in rows.iter().enumerate() {
                rows_xml.push_str(&format!("<a:tr h=\"370840\">"));
                for cell in row.as_array().into_iter().flatten() {
                    let v = cell.as_str().unwrap_or("");
                    rows_xml.push_str(&format!(
                        "<a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:t>{}</a:t></a:r></a:p></a:txBody></a:tc>",
                        escape_xml(v)
                    ));
                }
                rows_xml.push_str("</a:tr>");
                let _ = ri;
            }
            sp_tree.push_str(&format!(
                "<p:graphicFrame><a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/table\"><a:tbl><a:tblGrid>{grid}</a:tblGrid>{rows_xml}</a:tbl></a:graphicData></a:graphic></p:graphicFrame>"
            ));
        }
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>{}</p:spTree></p:cSld></p:sld>",
            sp_tree
        );
        slide_xmls.push(xml);
    }
    // presentation.xml.
    let mut sld_ids = String::new();
    for i in 0..slides_arr.len() {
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
    for i in 0..slides_arr.len() {
        pres_rels.push_str(&format!(
            "<Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide\" Target=\"slides/slide{}.xml\"/>",
            i + 1,
            i + 1
        ));
    }
    pres_rels.push_str("</Relationships>");
    // slideMaster.
    let master = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sldMaster xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld><p:clrMap bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" accent1=\"accent1\" accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" accent5=\"accent5\" accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"/></p:sldMaster>";
    let master_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout\" Target=\"../slideLayouts/slideLayout1.xml\"/><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme\" Target=\"../theme/theme1.xml\"/></Relationships>";
    // slideLayout.
    let layout = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sldLayout xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" type=\"blank\"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld></p:sldLayout>";
    let layout_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster\" Target=\"../slideMasters/slideMaster1.xml\"/></Relationships>";
    // theme.
    let theme = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<a:theme xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" name=\"Theme\"><a:themeElements><a:clrScheme name=\"Office\"><a:dk1><a:sysClr val=\"windowText\" lastClr=\"000000\"/></a:dk1><a:lt1><a:sysClr val=\"window\" lastClr=\"FFFFFF\"/></a:lt1><a:dk2><a:srgbClr val=\"44546A\"/></a:dk2><a:lt2><a:srgbClr val=\"E7E6E6\"/></a:lt2><a:accent1><a:srgbClr val=\"4472C4\"/></a:accent1><a:accent2><a:srgbClr val=\"ED7D31\"/></a:accent2><a:accent3><a:srgbClr val=\"A5A5A5\"/></a:accent3><a:accent4><a:srgbClr val=\"FFC000\"/></a:accent4><a:accent5><a:srgbClr val=\"5B9BD5\"/></a:accent5><a:accent6><a:srgbClr val=\"70AD47\"/></a:accent6><a:hlink><a:srgbClr val=\"0563C1\"/></a:hlink><a:folHlink><a:srgbClr val=\"954F72\"/></a:folHlink></a:clrScheme><a:fontScheme name=\"Office\"><a:majorFont><a:latin typeface=\"Calibri Light\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/></a:majorFont><a:minorFont><a:latin typeface=\"Calibri\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/></a:minorFont></a:fontScheme><a:fmtScheme name=\"Office\"><a:fillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:fillStyleLst><a:lnStyleLst><a:ln w=\"6350\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln><a:ln w=\"12700\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln><a:ln w=\"19050\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln></a:lnStyleLst><a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst><a:bgFillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>";
    // 슬라이드 rels.
    let mut entries: HashMap<String, String> = HashMap::new();
    // [Content_Types].xml.
    let mut ct = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/ppt/presentation.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml\"/><Override PartName=\"/ppt/slideMasters/slideMaster1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml\"/><Override PartName=\"/ppt/slideLayouts/slideLayout1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml\"/><Override PartName=\"/ppt/theme/theme1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.theme+xml\"/>",
    );
    for i in 0..slides_arr.len() {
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
        Ok(()) => OfficeResult::ok(json!({
            "path": path.to_string_lossy().to_string(),
            "slides": slides_arr.len(),
        })),
        Err(e) => OfficeResult::err(e),
    }
}

// ---------------------------------------------------------------- XML 헬퍼

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn unescape_xml(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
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

    #[test]
    fn parse_ref_works() {
        assert_eq!(parse_ref("A1"), Some((1, 1)));
        assert_eq!(parse_ref("Z100"), Some((26, 100)));
        assert_eq!(parse_ref("AA5"), Some((27, 5)));
        assert_eq!(parse_ref("bad"), None);
        assert_eq!(parse_ref(""), None);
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
}

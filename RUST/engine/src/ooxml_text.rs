//! Word · PowerPoint 글 읽기 (49차 BUG-010).
//!
//! 표는 행과 열을 지킨다 — 빈 칸도 자리를 남겨야 숫자가 다른 열로 옮겨 가지 않는다.
//! 한 문단이 여러 조각(run)으로 저장돼도 이어 읽는다(`1,2` + `34,567` → `1,234,567`).

use crate::xlsx::{parse_document, Element};
use serde_json::{json, Value};
use std::collections::HashMap;

/// 표 한 칸.
enum Cell {
    Text(String),
    /// 왼쪽 칸에 합쳐졌다.
    Left,
    /// 위 칸에 합쳐졌다.
    Up,
}

/// 합친 칸이 있을 때 붙이는 범례.
pub const MERGE_LEGEND: &str = "In tables, '<<' continues the cell to the left and '^^' the cell above (merged cells).";

fn row_line(cells: &[Cell]) -> String {
    let shown: Vec<String> = cells
        .iter()
        .map(|cell| match cell {
            Cell::Text(text) => text.replace('|', "\\|"),
            Cell::Left => "<<".to_string(),
            Cell::Up => "^^".to_string(),
        })
        .collect();
    format!("| {} |", shown.join(" | "))
}

/// 속성 — 접두사(`w:`)가 있든 없든.
fn attr(element: &Element, name: &str) -> Option<String> {
    element.prefixed_attr(name).or_else(|| element.attr(name))
}

/// `mc:AlternateContent` 는 같은 내용을 두 벌 담는다 — 하나만 읽는다.
fn branch(element: &Element) -> Option<&Element> {
    element.child("Choice").or_else(|| element.child("Fallback"))
}

/// 감싸는 요소(`sdt` 따위)를 지나 그 이름의 자식을 모은다.
fn wrapped<'a>(parent: &'a Element, name: &str, out: &mut Vec<&'a Element>) {
    for child in &parent.children {
        match child.local() {
            local if local == name => out.push(child),
            "sdt" | "sdtContent" | "customXml" | "ins" | "moveTo" | "smartTag" => wrapped(child, name, out),
            "AlternateContent" => {
                if let Some(chosen) = branch(child) {
                    wrapped(chosen, name, out);
                }
            }
            _ => {}
        }
    }
}

/// 기호 글꼴의 글자 — 체크 상자 여부처럼 뜻이 있는 것은 옮긴다.
fn symbol(code: &str) -> char {
    match u32::from_str_radix(code, 16).unwrap_or(0) & 0x0fff {
        0x0fe | 0x0fd | 0x052 | 0x054 => '☒',
        0x0a8 | 0x06f | 0x0a3 => '☐',
        0x0fc => '✓',
        0x0fb => '✗',
        0x0b7 | 0x0a7 | 0x076 | 0x0d8 => '•',
        0x0e0 | 0x0e8 => '→',
        _ => '\u{fffd}',
    }
}

// ---------------------------------------------------------------- Word

struct Word<'x> {
    xml: &'x str,
    /// 지금 문단에 걸린 글상자 — 문단 뒤에 따로 적는다.
    boxes: Vec<String>,
    merged: bool,
}

impl Word<'_> {
    /// 본문 · 칸 · 글상자의 블록을 차례로.
    fn blocks(&mut self, parent: &Element, in_cell: bool, out: &mut Vec<String>) {
        for child in &parent.children {
            match child.local() {
                "p" => {
                    let mut text = String::new();
                    self.inline(child, &mut text);
                    out.push(text);
                    for found in std::mem::take(&mut self.boxes) {
                        out.push(format!("[text box] {found}"));
                    }
                }
                "tbl" => {
                    let rows = self.table(child);
                    if in_cell {
                        let rows: Vec<String> = rows.iter().map(|r| row_line(r)).map(|r| r.trim_matches('|').trim().replace(" | ", " ¦ ")).collect();
                        out.push(format!("[nested table: {}]", rows.join(" // ")));
                    } else {
                        out.extend(rows.iter().map(|r| row_line(r)));
                    }
                }
                "oMath" | "oMathPara" => {
                    let mut text = String::new();
                    self.inline(child, &mut text);
                    out.push(text);
                }
                "del" | "moveFrom" | "sectPr" | "tcPr" | "pPr" => {}
                "AlternateContent" => {
                    if let Some(chosen) = branch(child) {
                        self.blocks(chosen, in_cell, out);
                    }
                }
                _ => self.blocks(child, in_cell, out),
            }
        }
    }

    /// 문단 안의 글.
    fn inline(&mut self, parent: &Element, out: &mut String) {
        for child in &parent.children {
            match child.local() {
                "t" => out.push_str(&child.text(self.xml)),
                "tab" | "ptab" => out.push('\t'),
                "br" | "cr" => out.push('\n'),
                "noBreakHyphen" => out.push('-'),
                "sym" => out.push(symbol(&attr(child, "char").unwrap_or_default())),
                "footnoteReference" => out.push_str(&format!("[footnote {}]", attr(child, "id").unwrap_or_default())),
                "endnoteReference" => out.push_str(&format!("[endnote {}]", attr(child, "id").unwrap_or_default())),
                // 지운 글 · 필드 명령 · 속성 · 덧말은 본문이 아니다.
                "pPr" | "rPr" | "delText" | "instrText" | "del" | "moveFrom" | "rt" => {}
                // 옛 양식의 체크 상자는 글자가 없다.
                "fldChar" => {
                    if let Some(check) = child.child("ffData").and_then(|d| d.child("checkBox")) {
                        let flag = check.child("checked").or_else(|| check.child("default"));
                        let on = flag.is_some_and(|f| !matches!(attr(f, "val").as_deref(), Some("0" | "false")));
                        out.push(if on { '☒' } else { '☐' });
                    }
                }
                "drawing" | "pict" | "object" => self.drawing(child, out),
                "txbxContent" => self.drawing(child, out),
                // 수식 — 분수·지수를 그냥 잇대면 `1/2` 가 `12` 가 된다.
                "f" if child.child("num").is_some() => {
                    out.push('(');
                    self.part(child, "num", out);
                    out.push_str(")/(");
                    self.part(child, "den", out);
                    out.push(')');
                }
                "sSup" | "sSub" => {
                    self.part(child, "e", out);
                    let (mark, name) = if child.local() == "sSup" { ('^', "sup") } else { ('_', "sub") };
                    out.push(mark);
                    out.push('(');
                    self.part(child, name, out);
                    out.push(')');
                }
                "rad" => {
                    self.part(child, "deg", out);
                    out.push_str("√(");
                    self.part(child, "e", out);
                    out.push(')');
                }
                "AlternateContent" => {
                    if let Some(chosen) = branch(child) {
                        self.inline(chosen, out);
                    }
                }
                _ => self.inline(child, out),
            }
        }
    }

    fn part(&mut self, parent: &Element, name: &str, out: &mut String) {
        if let Some(found) = parent.child(name) {
            self.inline(found, out);
        }
    }

    /// 그림 틀 — 글상자 글은 모으고, 읽지 않는 것(차트·다이어그램)은 있다고 적는다.
    fn drawing(&mut self, element: &Element, out: &mut String) {
        match element.local() {
            "txbxContent" => {
                let mut lines = Vec::new();
                let outer = std::mem::take(&mut self.boxes);
                self.blocks(element, true, &mut lines);
                let inner = std::mem::replace(&mut self.boxes, outer);
                lines.retain(|l| !l.trim().is_empty());
                if !lines.is_empty() {
                    self.boxes.push(lines.join(" / "));
                }
                self.boxes.extend(inner);
            }
            "chart" => out.push_str("[chart: data not read]"),
            "relIds" => out.push_str("[diagram: text not read]"),
            "OLEObject" => out.push_str("[embedded object: not read]"),
            "AlternateContent" => {
                if let Some(chosen) = branch(element) {
                    self.drawing(chosen, out);
                }
            }
            _ => {
                for child in &element.children {
                    self.drawing(child, out);
                }
            }
        }
    }

    fn table(&mut self, table: &Element) -> Vec<Vec<Cell>> {
        let mut rows = Vec::new();
        wrapped(table, "tr", &mut rows);
        let number = |element: Option<&Element>| element.and_then(|e| attr(e, "val")).and_then(|v| v.parse::<usize>().ok());
        let mut out = Vec::new();
        for row in rows {
            let properties = row.child("trPr");
            if properties.is_some_and(|p| p.child("del").is_some()) {
                continue;
            }
            let mut line = Vec::new();
            let before = number(properties.and_then(|p| p.child("gridBefore"))).unwrap_or(0).min(64);
            line.extend((0..before).map(|_| Cell::Text(String::new())));
            let mut cells = Vec::new();
            wrapped(row, "tc", &mut cells);
            for cell in cells {
                let properties = cell.child("tcPr");
                let span = number(properties.and_then(|p| p.child("gridSpan"))).unwrap_or(1).clamp(1, 64);
                // `val` 이 없으면 이어지는 칸이다.
                let continues = |name: &str| {
                    properties.and_then(|p| p.child(name)).is_some_and(|m| attr(m, "val").as_deref() != Some("restart"))
                };
                let mut lines = Vec::new();
                self.blocks(cell, true, &mut lines);
                lines.retain(|l| !l.trim().is_empty());
                let text = lines.join(" / ").replace('\n', " / ");
                let (up, left) = (continues("vMerge") && text.is_empty(), continues("hMerge") && text.is_empty());
                self.merged |= up || left || span > 1;
                line.push(match () {
                    _ if up => Cell::Up,
                    _ if left => Cell::Left,
                    _ => Cell::Text(text),
                });
                line.extend((1..span).map(|_| if up { Cell::Up } else { Cell::Left }));
            }
            let after = number(properties.and_then(|p| p.child("gridAfter"))).unwrap_or(0).min(64);
            line.extend((0..after).map(|_| Cell::Text(String::new())));
            out.push(line);
        }
        out
    }
}

fn word_part(xml: &str, merged: &mut bool) -> Result<Vec<String>, String> {
    let root = parse_document(xml)?;
    let mut word = Word { xml, boxes: Vec::new(), merged: false };
    let mut out = Vec::new();
    word.blocks(&root, false, &mut out);
    *merged |= word.merged;
    Ok(out)
}

/// `.docx` 의 글 — 본문 문단·표 행은 `paragraphs`, 머리글·바닥글·각주는 이름 붙여 따로.
pub fn read_word(entries: &HashMap<String, String>) -> Result<Value, String> {
    let document = entries.get("word/document.xml").ok_or("not a docx: word/document.xml missing")?;
    let mut merged = false;
    let paragraphs = word_part(document, &mut merged).map_err(|e| format!("damaged .docx (word/document.xml): {e}"))?;
    let mut result = json!({ "paragraphs": paragraphs });
    let mut unread = Vec::new();

    let mut names: Vec<&String> = entries.keys().collect();
    names.sort();
    for (key, prefix) in [("headers", "word/header"), ("footers", "word/footer")] {
        let mut found: Vec<String> = Vec::new();
        for name in names.iter().filter(|n| n.starts_with(prefix) && n.ends_with(".xml")) {
            match word_part(&entries[*name], &mut merged) {
                Ok(mut lines) => {
                    lines.retain(|l| !l.trim().is_empty());
                    let text = lines.join("\n");
                    if !text.is_empty() && !found.contains(&text) {
                        found.push(text);
                    }
                }
                Err(_) => unread.push((*name).clone()),
            }
        }
        if !found.is_empty() {
            result[key] = json!(found);
        }
    }

    for (key, part, element) in [("footnotes", "word/footnotes.xml", "footnote"), ("endnotes", "word/endnotes.xml", "endnote")] {
        let Some(xml) = entries.get(part) else { continue };
        let Ok(root) = parse_document(xml) else {
            unread.push(part.to_string());
            continue;
        };
        let mut found = Vec::new();
        for note in root.children_named(element) {
            // 구분선은 각주가 아니다.
            if attr(note, "type").is_some_and(|t| t != "normal") {
                continue;
            }
            let mut word = Word { xml, boxes: Vec::new(), merged: false };
            let mut lines = Vec::new();
            word.blocks(note, false, &mut lines);
            lines.retain(|l| !l.trim().is_empty());
            if !lines.is_empty() {
                found.push(format!("{}: {}", attr(note, "id").unwrap_or_default(), lines.join(" ").trim()));
            }
        }
        if !found.is_empty() {
            result[key] = json!(found);
        }
    }

    if merged {
        result["note"] = json!(MERGE_LEGEND);
    }
    if !unread.is_empty() {
        result["warning"] = json!(crate::i18n::tr(
            &format!("문서의 일부({})가 손상되어 읽지 못했습니다.", unread.join(", ")),
            &format!("Some parts of the document are damaged and were not read: {}", unread.join(", ")),
        ));
    }
    Ok(result)
}

// ---------------------------------------------------------------- PowerPoint

struct Slide<'x> {
    xml: &'x str,
    /// 노트 쪽 — 쪽 번호 · 날짜 · 머리글 자리는 발표자 메모가 아니다.
    notes: bool,
    merged: bool,
}

impl Slide<'_> {
    fn walk(&mut self, element: &Element, out: &mut Vec<String>) {
        match element.local() {
            "sp" if self.notes && is_page_furniture(element) => {}
            "p" => {
                let mut text = String::new();
                self.inline(element, &mut text);
                if !text.is_empty() {
                    out.push(text);
                }
            }
            "tbl" => {
                for row in element.children_named("tr") {
                    let cells: Vec<Cell> = row.children_named("tc").map(|cell| self.cell(cell)).collect();
                    out.push(row_line(&cells));
                }
            }
            "chart" => out.push("[chart: data not read]".to_string()),
            "pPr" | "rPr" => {}
            "AlternateContent" => {
                if let Some(chosen) = branch(element) {
                    self.walk(chosen, out);
                }
            }
            _ => {
                for child in &element.children {
                    self.walk(child, out);
                }
            }
        }
    }

    fn cell(&mut self, cell: &Element) -> Cell {
        let set = |name: &str| matches!(cell.attr(name).as_deref(), Some("1" | "true"));
        let mut lines = Vec::new();
        self.walk(cell, &mut lines);
        let text = lines.join(" / ").replace('\n', " / ");
        let (left, up) = (set("hMerge") && text.is_empty(), set("vMerge") && text.is_empty());
        self.merged |= left || up;
        match () {
            _ if up => Cell::Up,
            _ if left => Cell::Left,
            _ => Cell::Text(text),
        }
    }

    fn inline(&mut self, parent: &Element, out: &mut String) {
        for child in &parent.children {
            match child.local() {
                "t" => out.push_str(&child.text(self.xml)),
                "br" => out.push('\n'),
                "tab" => out.push('\t'),
                "pPr" | "rPr" | "endParaRPr" => {}
                "AlternateContent" => {
                    if let Some(chosen) = branch(child) {
                        self.inline(chosen, out);
                    }
                }
                _ => self.inline(child, out),
            }
        }
    }
}

fn is_page_furniture(shape: &Element) -> bool {
    let kind = shape.child("nvSpPr").and_then(|n| n.child("nvPr")).and_then(|n| n.child("ph")).and_then(|p| p.attr("type"));
    matches!(kind.as_deref(), Some("sldImg" | "sldNum" | "dt" | "hdr" | "ftr"))
}

/// 슬라이드 · 노트 · 다이어그램 XML 의 글 — 문단은 한 줄, 표는 행마다 한 줄. 두 번째 값은 합친 칸이 있었는지.
pub fn slide_text(xml: &str, notes: bool) -> Result<(Vec<String>, bool), String> {
    // 조각만 있는 XML 도 읽는다 — 뿌리 하나로 감싼다.
    let wrapped = format!("<x>{xml}</x>");
    let root = parse_document(&wrapped)?;
    let mut slide = Slide { xml: &wrapped, notes, merged: false };
    let mut out = Vec::new();
    slide.walk(&root, &mut out);
    if out.is_empty() {
        // 문단 표식이 없는 조각(일부 도구가 만든 XML) — 글 조각만 모은다.
        let mut text = String::new();
        collect_runs(&root, &wrapped, &mut text);
        if !text.is_empty() {
            out.push(text);
        }
    }
    Ok((out, slide.merged))
}

fn collect_runs(element: &Element, xml: &str, out: &mut String) {
    if element.local() == "t" {
        out.push_str(&element.text(xml));
    }
    for child in &element.children {
        collect_runs(child, xml, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(parts: &[(&str, &str)]) -> HashMap<String, String> {
        parts.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn strings(value: &Value) -> Vec<&str> {
        value.as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default()
    }

    #[test]
    fn word_tables_keep_empty_and_merged_cells_and_runs_stay_together() {
        let cell = |text: &str| format!("<w:tc><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>");
        let empty = "<w:tc><w:p/></w:tc>";
        let document = format!(
            "<w:document><w:body><w:p><w:pPr><w:tabs><w:tab w:val=\"left\"/></w:tabs></w:pPr><w:r><w:t>매출은 1,2</w:t></w:r><w:r><w:t>34,567</w:t></w:r><w:del><w:r><w:delText>999</w:delText></w:r></w:del><w:r><w:footnoteReference w:id=\"1\"/></w:r></w:p>\
             <w:tbl><w:tr>{}{}{}{}</w:tr><w:tr>{}{empty}{}{empty}</w:tr>\
             <w:tr><w:tc><w:tcPr><w:gridSpan w:val=\"2\"/></w:tcPr><w:p><w:r><w:t>합계</w:t></w:r></w:p></w:tc><w:tc><w:tcPr><w:vMerge w:val=\"restart\"/></w:tcPr><w:p><w:r><w:t>a|b</w:t></w:r></w:p></w:tc>{empty}</w:tr>\
             <w:tr><w:trPr><w:gridBefore w:val=\"2\"/></w:trPr><w:tc><w:tcPr><w:vMerge/></w:tcPr><w:p/></w:tc><w:tc><w:tbl><w:tr>{}{}</w:tr></w:tbl><w:p/></w:tc></w:tr></w:tbl></w:body></w:document>",
            cell("매장"), cell("10월"), cell("11월"), cell("12월"), cell("강남"), cell("300"), cell("x"), cell("y"),
        );
        let result = read_word(&package(&[
            ("word/document.xml", &document),
            ("word/header1.xml", "<w:hdr><w:p><w:r><w:t>대외비</w:t></w:r></w:p></w:hdr>"),
            ("word/footer1.xml", "<w:ftr><w:p/></w:ftr>"),
            ("word/footnotes.xml", "<w:footnotes><w:footnote w:type=\"separator\" w:id=\"0\"><w:p/></w:footnote><w:footnote w:id=\"1\"><w:p><w:r><w:t>부가세 별도</w:t></w:r></w:p></w:footnote></w:footnotes>"),
        ]))
        .unwrap();
        assert_eq!(
            strings(&result["paragraphs"]),
            [
                "매출은 1,234,567[footnote 1]",
                "| 매장 | 10월 | 11월 | 12월 |",
                "| 강남 |  | 300 |  |",
                "| 합계 | << | a\\|b |  |",
                "|  |  | ^^ | [nested table: x ¦ y] |",
            ],
            "{result}"
        );
        assert_eq!(strings(&result["headers"]), ["대외비"]);
        assert!(result.get("footers").is_none());
        assert_eq!(strings(&result["footnotes"]), ["1: 부가세 별도"]);
        assert!(result["note"].as_str().is_some_and(|n| n.contains("<<")));
    }

    #[test]
    fn word_text_boxes_are_read_once_and_math_and_checkboxes_keep_their_meaning() {
        let document = "<w:document><w:body><w:p><w:r><w:t>본문</w:t></w:r><w:r><mc:AlternateContent>\
            <mc:Choice><w:drawing><wps:txbx><w:txbxContent><w:p><w:r><w:t>상자 500</w:t></w:r></w:p></w:txbxContent></wps:txbx></w:drawing></mc:Choice>\
            <mc:Fallback><w:pict><v:textbox><w:txbxContent><w:p><w:r><w:t>상자 500</w:t></w:r></w:p></w:txbxContent></v:textbox></w:pict></mc:Fallback>\
            </mc:AlternateContent></w:r></w:p>\
            <w:p><m:oMath><m:f><m:num><m:r><m:t>1</m:t></m:r></m:num><m:den><m:r><m:t>2</m:t></m:r></m:den></m:f></m:oMath></w:p>\
            <w:p><w:r><w:sym w:font=\"Wingdings\" w:char=\"F0FE\"/><w:t> 동의</w:t><w:br/><w:t>끝</w:t></w:r></w:p></w:body></w:document>";
        let result = read_word(&package(&[("word/document.xml", document)])).unwrap();
        assert_eq!(strings(&result["paragraphs"]), ["본문", "[text box] 상자 500", "(1)/(2)", "☒ 동의\n끝"], "{result}");
    }

    #[test]
    fn slide_tables_keep_their_rows_and_notes_drop_the_page_number() {
        let cell = |text: &str, extra: &str| format!("<a:tc{extra}><a:txBody><a:bodyPr/><a:p><a:r><a:t>{text}</a:t></a:r></a:p></a:txBody></a:tc>");
        let empty = "<a:tc><a:txBody><a:p><a:endParaRPr/></a:p></a:txBody></a:tc>";
        let slide = format!(
            "<p:sld><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>표</a:t></a:r></a:p></p:txBody></p:sp><p:graphicFrame><a:graphic><a:graphicData><a:tbl><a:tr>{}{}{}</a:tr><a:tr>{}{empty}{}</a:tr><a:tr>{}{}{}</a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame></p:spTree></p:cSld></p:sld>",
            cell("매장", ""), cell("10월", ""), cell("11월", ""), cell("강남", ""), cell("300", ""),
            cell("합계", " gridSpan=\"2\""), cell("", " hMerge=\"1\""), cell("300", ""),
        );
        let (lines, merged) = slide_text(&slide, false).unwrap();
        assert_eq!(lines, ["표", "| 매장 | 10월 | 11월 |", "| 강남 |  | 300 |", "| 합계 | << | 300 |"]);
        assert!(merged);

        let notes = "<p:notes><p:sp><p:nvSpPr><p:nvPr><p:ph type=\"body\"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>메모</a:t></a:r></a:p></p:txBody></p:sp>\
            <p:sp><p:nvSpPr><p:nvPr><p:ph type=\"sldNum\"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:fld><a:t>7</a:t></a:fld></a:p></p:txBody></p:sp></p:notes>";
        assert_eq!(slide_text(notes, true).unwrap().0, ["메모"]);
    }
}

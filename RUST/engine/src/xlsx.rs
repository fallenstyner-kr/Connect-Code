//! xlsx XML 읽기·편집 (`BUG-001`).
//!
//! 정규식으로 XML 을 고치면 `<c r="B7" s="4"/>` 같은 빈 칸을 여는 태그로 읽어 옆 칸을
//! 삼키고, 서식·순서·문자열 표가 깨진다. 여기서는 **요소 구조를 해석**하고, 편집은
//! `sheetData` 안에서 대상 칸만 바꾼다. 바꾸지 않은 행·부품은 원문 그대로 남긴다.

use std::collections::{BTreeMap, HashSet};

/// 시트의 마지막 열(XFD)과 행.
pub const MAX_COLUMN: usize = 16_384;
pub const MAX_ROW: usize = 1_048_576;
/// 한 칸에 담을 수 있는 글자 수(UTF-16 단위).
pub const MAX_CELL_TEXT: usize = 32_767;

// ---------------------------------------------------------------- XML

/// 해석한 요소 하나. 위치는 원문 바이트 오프셋이다.
#[derive(Debug, Clone)]
pub struct Element {
    pub name: String,
    /// (이름, 원문 값 — 이스케이프된 그대로).
    pub attrs: Vec<(String, String)>,
    pub start: usize,
    pub open_end: usize,
    pub close_start: usize,
    pub end: usize,
    pub children: Vec<Element>,
}

impl Element {
    /// 접두사를 뗀 이름.
    pub fn local(&self) -> &str {
        local_name(&self.name)
    }

    /// 접두사(`x:`) — 없으면 빈 문자열.
    pub fn prefix(&self) -> &str {
        self.name.rfind(':').map(|i| &self.name[..=i]).unwrap_or("")
    }

    pub fn attr(&self, name: &str) -> Option<String> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| decode_text(v))
    }

    /// 접두사가 무엇이든 로컬 이름이 같은 **접두사 있는** 속성 (`r:id`).
    pub fn prefixed_attr(&self, local: &str) -> Option<String> {
        self.attrs
            .iter()
            .find(|(k, _)| k.contains(':') && !k.starts_with("xmlns") && local_name(k) == local)
            .map(|(_, v)| decode_text(v))
    }

    pub fn child(&self, local: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.local() == local)
    }

    pub fn children_named<'a>(&'a self, local: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
        self.children.iter().filter(move |c| c.local() == local)
    }

    /// 자식 요소가 없는 요소의 글 (엔티티·CDATA 해석).
    pub fn text(&self, xml: &str) -> String {
        decode_content(&xml[self.open_end..self.close_start])
    }

    pub fn raw<'a>(&self, xml: &'a str) -> &'a str {
        &xml[self.start..self.end]
    }
}

fn local_name(name: &str) -> &str {
    name.rfind(':').map(|i| &name[i + 1..]).unwrap_or(name)
}

/// 문서를 해석해 최상위 요소를 돌려준다.
pub fn parse_document(xml: &str) -> Result<Element, String> {
    let bytes = xml.as_bytes();
    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;
    let mut at = 0usize;
    while let Some(offset) = xml[at..].find('<') {
        let start = at + offset;
        let rest = &xml[start..];
        let skip_to = |marker: &str| -> Result<usize, String> {
            rest.find(marker)
                .map(|i| start + i + marker.len())
                .ok_or_else(|| format!("XML 이 끝나지 않았습니다({marker} 없음)"))
        };
        if rest.starts_with("<?") {
            at = skip_to("?>")?;
            continue;
        }
        if rest.starts_with("<!--") {
            at = skip_to("-->")?;
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            at = skip_to("]]>")?;
            continue;
        }
        if rest.starts_with("<!") {
            at = skip_to(">")?;
            continue;
        }
        if rest.starts_with("</") {
            let close = skip_to(">")?;
            let name = xml[start + 2..close - 1].trim();
            let mut element = stack.pop().ok_or_else(|| format!("짝 없는 닫는 태그 </{name}>"))?;
            if element.name != name {
                return Err(format!("태그 짝이 맞지 않습니다: <{}> … </{name}>", element.name));
            }
            element.close_start = start;
            element.end = close;
            match stack.last_mut() {
                Some(parent) => parent.children.push(element),
                None => root = Some(element),
            }
            at = close;
            continue;
        }
        let (element, self_closing) = parse_open_tag(xml, bytes, start)?;
        at = element.open_end;
        if self_closing {
            match stack.last_mut() {
                Some(parent) => parent.children.push(element),
                None => root = Some(element),
            }
        } else {
            // SEC-H10: 악의적 중첩 XML 로 인한 스택 오버플로 방지.
            if stack.len() >= 128 {
                return Err("XML 중첩 깊이가 상한(128)을 초과했습니다".to_string());
            }
            stack.push(element);
        }
    }
    if !stack.is_empty() {
        return Err(format!("닫히지 않은 태그 <{}>", stack[stack.len() - 1].name));
    }
    root.ok_or_else(|| "XML 요소가 없습니다".to_string())
}

fn parse_open_tag(xml: &str, bytes: &[u8], start: usize) -> Result<(Element, bool), String> {
    let broken = || "깨진 XML 태그".to_string();
    let is_space = |b: u8| matches!(b, b' ' | b'\t' | b'\r' | b'\n');
    let mut i = start + 1;
    while i < bytes.len() && !is_space(bytes[i]) && !matches!(bytes[i], b'/' | b'>') {
        i += 1;
    }
    let name = xml[start + 1..i].to_string();
    if name.is_empty() {
        return Err(broken());
    }
    let mut attrs = Vec::new();
    loop {
        while i < bytes.len() && is_space(bytes[i]) {
            i += 1;
        }
        match bytes.get(i) {
            Some(b'>') => {
                let open_end = i + 1;
                let element = Element { name, attrs, start, open_end, close_start: open_end, end: open_end, children: Vec::new() };
                return Ok((element, false));
            }
            Some(b'/') if bytes.get(i + 1) == Some(&b'>') => {
                let open_end = i + 2;
                let element = Element { name, attrs, start, open_end, close_start: open_end, end: open_end, children: Vec::new() };
                return Ok((element, true));
            }
            Some(_) => {}
            None => return Err(broken()),
        }
        let key_start = i;
        while i < bytes.len() && !is_space(bytes[i]) && !matches!(bytes[i], b'=' | b'>' | b'/') {
            i += 1;
        }
        let key = xml[key_start..i].to_string();
        while i < bytes.len() && is_space(bytes[i]) {
            i += 1;
        }
        if key.is_empty() || bytes.get(i) != Some(&b'=') {
            return Err(broken());
        }
        i += 1;
        while i < bytes.len() && is_space(bytes[i]) {
            i += 1;
        }
        let quote = match bytes.get(i) {
            Some(q @ (b'"' | b'\'')) => *q,
            _ => return Err(broken()),
        };
        i += 1;
        let value_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        if i >= bytes.len() {
            return Err(broken());
        }
        attrs.push((key, xml[value_start..i].to_string()));
        i += 1;
    }
}

/// 요소 내용(글) — CDATA 는 그대로, 주석은 버리고, 나머지는 엔티티를 푼다.
fn decode_content(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(i) = rest.find("<!") {
        out.push_str(&decode_text(&rest[..i]));
        let tail = &rest[i..];
        if let Some(body) = tail.strip_prefix("<![CDATA[") {
            let end = body.find("]]>").unwrap_or(body.len());
            out.push_str(&body[..end]);
            rest = &body[(end + 3).min(body.len())..];
        } else {
            let end = tail.find("-->").map(|e| e + 3).unwrap_or(tail.len());
            rest = &tail[end..];
        }
    }
    out.push_str(&decode_text(rest));
    out
}

/// 이름·숫자 엔티티를 푼다 (`&#54408;` · `&#xD55C;` 포함).
pub fn decode_text(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let decoded = tail.find(';').filter(|end| *end <= 12).and_then(|end| {
            let name = &tail[1..end];
            let ch = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => name
                    .strip_prefix("#x")
                    .or_else(|| name.strip_prefix("#X"))
                    .map(|h| u32::from_str_radix(h, 16).ok())
                    .unwrap_or_else(|| name.strip_prefix('#').and_then(|d| d.parse().ok()))
                    .and_then(char::from_u32),
            };
            ch.map(|c| (c, end))
        });
        match decoded {
            Some((c, end)) => {
                out.push(c);
                rest = &tail[end + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// XML 글·속성 값으로 — XML 1.0 이 담을 수 없는 제어 문자는 뺀다(남기면 파일이 열리지 않는다).
pub fn escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' => out.push(c),
            '\r' => out.push_str("&#13;"),
            c if c < ' ' || c == '\u{fffe}' || c == '\u{ffff}' => {}
            c => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------- 셀 참조

/// "B7" → (열, 행). 시트 범위를 벗어나면 `None`.
pub fn parse_cell_ref(reference: &str) -> Option<(usize, usize)> {
    let reference = reference.trim().replace('$', "");
    let split = reference.find(|c: char| c.is_ascii_digit())?;
    let (letters, digits) = reference.split_at(split);
    if letters.is_empty() || letters.len() > 3 || !letters.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    if !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let column = letters
        .chars()
        .fold(0usize, |acc, c| acc * 26 + (c.to_ascii_uppercase() as usize - 'A' as usize + 1));
    let row: usize = digits.parse().ok()?;
    (column <= MAX_COLUMN && (1..=MAX_ROW).contains(&row)).then_some((column, row))
}

pub fn column_letters(column: usize) -> String {
    let mut letters = String::new();
    let mut c = column;
    while c > 0 {
        c -= 1;
        letters.insert(0, (b'A' + (c % 26) as u8) as char);
        c /= 26;
    }
    letters
}

pub fn cell_ref(column: usize, row: usize) -> String {
    format!("{}{}", column_letters(column), row)
}

/// "A1:C3" 또는 "A1" → 좌상단 · 우하단.
pub fn parse_area(area: &str) -> Option<((usize, usize), (usize, usize))> {
    let (a, b) = area.split_once(':').unwrap_or((area, area));
    Some((parse_cell_ref(a)?, parse_cell_ref(b)?))
}

fn contains(area: ((usize, usize), (usize, usize)), cell: (usize, usize)) -> bool {
    let ((c1, r1), (c2, r2)) = area;
    cell.0 >= c1 && cell.0 <= c2 && cell.1 >= r1 && cell.1 <= r2
}

// ---------------------------------------------------------------- 통합 문서

/// 시트 이름과 관계 ID (문서 순서).
pub fn workbook_sheets(workbook_xml: &str) -> Result<Vec<(String, String)>, String> {
    let root = parse_document(workbook_xml)?;
    let sheets = root.child("sheets").ok_or("workbook.xml 에 sheets 가 없습니다")?;
    Ok(sheets
        .children_named("sheet")
        .filter_map(|s| Some((s.attr("name")?, s.prefixed_attr("id")?)))
        .collect())
}

/// 관계 파일 → (ID, 종류, 대상).
pub fn relationships(rels_xml: &str) -> Vec<(String, String, String)> {
    let Ok(root) = parse_document(rels_xml) else {
        return Vec::new();
    };
    root.children_named("Relationship")
        .filter_map(|r| Some((r.attr("Id")?, r.attr("Type").unwrap_or_default(), r.attr("Target")?)))
        .collect()
}

/// 서식 있는 글(`<si>` · `<is>`)의 보이는 글자 — 발음 표기(`rPh`)는 제외한다.
fn rich_text(element: &Element, xml: &str) -> String {
    let mut out = String::new();
    for child in &element.children {
        match child.local() {
            "t" => out.push_str(&child.text(xml)),
            "r" => out.push_str(&rich_text(child, xml)),
            _ => {}
        }
    }
    out
}

pub fn shared_strings(xml: &str) -> Result<Vec<String>, String> {
    let root = parse_document(xml)?;
    Ok(root.children_named("si").map(|si| rich_text(si, xml)).collect())
}

/// 읽은 칸 하나.
#[derive(Debug, Clone, PartialEq)]
pub struct CellValue {
    pub column: usize,
    pub row: usize,
    pub value: String,
    /// 수식 본문(`=` 없음). 계산값이 저장되지 않은 파일에서도 칸이 사라지지 않게 한다(BUG-020).
    pub formula: Option<String>,
}

/// 행 요소와 그 안 칸들의 위치 — `r` 이 없으면 앞 칸 다음으로 본다.
fn rows_with_positions<'a>(sheet_data: &'a Element) -> Vec<(usize, &'a Element, Vec<(usize, &'a Element)>)> {
    let mut rows = Vec::new();
    let mut previous_row = 0usize;
    for row in sheet_data.children_named("row") {
        let row_no = row.attr("r").and_then(|v| v.parse().ok()).unwrap_or(previous_row + 1);
        previous_row = row_no;
        let mut cells = Vec::new();
        let mut previous_column = 0usize;
        for cell in row.children_named("c") {
            let column = cell
                .attr("r")
                .and_then(|v| parse_cell_ref(&v))
                .map(|(c, _)| c)
                .unwrap_or(previous_column + 1);
            previous_column = column;
            cells.push((column, cell));
        }
        rows.push((row_no, row, cells));
    }
    rows
}

pub fn read_cells(sheet_xml: &str, shared: &[String]) -> Result<Vec<CellValue>, String> {
    let root = parse_document(sheet_xml)?;
    let Some(sheet_data) = root.child("sheetData") else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for (row, _, cells) in rows_with_positions(sheet_data) {
        for (column, cell) in cells {
            let raw = cell.child("v").map(|v| v.text(sheet_xml));
            let value = match cell.attr("t").as_deref() {
                Some("s") => raw
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .and_then(|i| shared.get(i).cloned())
                    .unwrap_or_default(),
                Some("inlineStr") => cell.child("is").map(|is| rich_text(is, sheet_xml)).unwrap_or_default(),
                Some("b") => match raw.as_deref().map(str::trim) {
                    Some("1") => "true".into(),
                    Some("0") => "false".into(),
                    _ => raw.unwrap_or_default(),
                },
                _ => raw.unwrap_or_default(),
            };
            let formula = cell.child("f").map(|f| f.text(sheet_xml));
            out.push(CellValue { column, row, value, formula });
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- 편집

/// 칸에 쓸 값.
#[derive(Debug, Clone, PartialEq)]
pub enum NewValue {
    Text(String),
    /// 수식 본문(`=` 없음).
    Formula(String),
    /// 검증을 마친 숫자 표기.
    Number(String),
    Bool(bool),
    Blank,
}

#[derive(Debug, Clone)]
pub struct CellEdit {
    pub column: usize,
    pub row: usize,
    pub value: NewValue,
}

#[derive(Debug)]
pub struct SheetEdit {
    pub xml: String,
    /// 값으로 덮어쓴 수식 칸.
    pub removed_formulas: Vec<String>,
}

struct RowState {
    /// 바꾸지 않은 행은 원문 그대로.
    raw: String,
    dirty: bool,
    prefix: String,
    attrs: Vec<(String, String)>,
    cells: BTreeMap<usize, String>,
    /// 칸이 아닌 자식(`extLst`).
    extra: String,
}

/// 수식 칸이 다른 칸과 얽혀 있어 한 칸만 바꿀 수 없는 범위.
#[derive(Default)]
struct FormulaLinks {
    /// (기준 칸, 같은 공유 수식을 쓰는 다른 칸들)
    shared: Vec<((usize, usize), Vec<(usize, usize)>)>,
    /// 배열·데이터 표 수식의 범위
    blocks: Vec<((usize, usize), (usize, usize))>,
}

fn formula_links(sheet_data: &Element) -> FormulaLinks {
    let mut masters: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut users: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();
    let mut links = FormulaLinks::default();
    for (row, _, cells) in rows_with_positions(sheet_data) {
        for (column, cell) in cells {
            let Some(f) = cell.child("f") else { continue };
            match f.attr("t").as_deref() {
                Some("shared") => {
                    let id = f.attr("si").unwrap_or_default();
                    if f.attr("ref").is_some() {
                        masters.insert(id, (column, row));
                    } else {
                        users.entry(id).or_default().push((column, row));
                    }
                }
                Some("array") | Some("dataTable") => {
                    if let Some(area) = f.attr("ref").and_then(|a| parse_area(&a)) {
                        links.blocks.push(area);
                    }
                }
                _ => {}
            }
        }
    }
    for (id, master) in masters {
        if let Some(dependents) = users.remove(&id) {
            links.shared.push((master, dependents));
        }
    }
    links
}

fn check_linked_formulas(links: &FormulaLinks, edits: &[CellEdit]) -> Result<(), String> {
    let targets: HashSet<(usize, usize)> = edits.iter().map(|e| (e.column, e.row)).collect();
    for edit in edits {
        let cell = (edit.column, edit.row);
        if let Some(area) = links.blocks.iter().find(|a| a.0 != a.1 && contains(**a, cell)) {
            return Err(format!(
                "{} 은(는) 배열 수식 범위 {}:{} 안에 있어 한 칸만 바꿀 수 없습니다. 파일은 바꾸지 않았습니다.",
                cell_ref(cell.0, cell.1),
                cell_ref((area.0).0, (area.0).1),
                cell_ref((area.1).0, (area.1).1)
            ));
        }
        if let Some((_, dependents)) = links.shared.iter().find(|(master, _)| *master == cell) {
            let left: Vec<String> = dependents
                .iter()
                .filter(|d| !targets.contains(*d))
                .take(5)
                .map(|d| cell_ref(d.0, d.1))
                .collect();
            if !left.is_empty() {
                return Err(format!(
                    "{} 은(는) 공유 수식의 기준 칸이라 바꾸면 {} 의 수식이 깨집니다. 파일은 바꾸지 않았습니다.",
                    cell_ref(cell.0, cell.1),
                    left.join(", ")
                ));
            }
        }
    }
    Ok(())
}

/// `<cols>` 의 열 기본 서식.
fn column_styles(root: &Element) -> Vec<(usize, usize, String)> {
    let Some(cols) = root.child("cols") else {
        return Vec::new();
    };
    cols.children_named("col")
        .filter_map(|c| {
            Some((c.attr("min")?.parse().ok()?, c.attr("max")?.parse().ok()?, c.attr("style")?))
        })
        .collect()
}

fn attrs_text(attrs: &[(String, String)]) -> String {
    attrs
        .iter()
        .map(|(k, v)| {
            // 원문 값은 이미 이스케이프되어 있다. 작은따옴표로 감쌌던 값의 `"` 만 바꿔 준다.
            format!(" {k}=\"{}\"", v.replace('"', "&quot;"))
        })
        .collect()
}

/// 새 칸 XML. `kept` 는 보존할 속성(서식 번호 등).
fn cell_xml(prefix: &str, reference: &str, kept: &[(String, String)], value: &NewValue) -> String {
    let head = format!("<{prefix}c r=\"{reference}\"{}", attrs_text(kept));
    match value {
        NewValue::Blank => format!("{head}/>"),
        NewValue::Formula(f) => format!("{head}><{prefix}f>{}</{prefix}f></{prefix}c>", escape_text(f)),
        NewValue::Number(n) => format!("{head}><{prefix}v>{n}</{prefix}v></{prefix}c>"),
        NewValue::Bool(b) => format!(
            "{head} t=\"b\"><{prefix}v>{}</{prefix}v></{prefix}c>",
            u8::from(*b)
        ),
        // 문자열은 칸 안에 직접 담는다 — 문자열 표를 건드리지 않아 다른 칸에 영향이 없다.
        NewValue::Text(s) => format!(
            "{head} t=\"inlineStr\"><{prefix}is><{prefix}t xml:space=\"preserve\">{}</{prefix}t></{prefix}is></{prefix}c>",
            escape_text(s)
        ),
    }
}

/// 칸 원문에 `r` 이 없으면 넣는다.
fn with_reference(cell: &Element, xml: &str, reference: &str) -> String {
    let raw = cell.raw(xml);
    if cell.attrs.iter().any(|(k, _)| k == "r") {
        return raw.to_string();
    }
    let head = cell.name.len() + 1;
    format!("{} r=\"{reference}\"{}", &raw[..head], &raw[head..])
}

fn load_rows(sheet_data: &Element, xml: &str) -> Result<BTreeMap<usize, RowState>, String> {
    let mut rows = BTreeMap::new();
    for (row_no, row, cells) in rows_with_positions(sheet_data) {
        let mut state = RowState {
            raw: row.raw(xml).to_string(),
            dirty: row.attr("r").is_none() || cells.iter().any(|(_, c)| c.attr("r").is_none()),
            prefix: row.prefix().to_string(),
            attrs: row.attrs.iter().filter(|(k, _)| k != "r").cloned().collect(),
            cells: BTreeMap::new(),
            extra: row.children.iter().filter(|c| c.local() != "c").map(|c| c.raw(xml)).collect(),
        };
        for (column, cell) in cells {
            let reference = cell_ref(column, row_no);
            if state.cells.insert(column, with_reference(cell, xml, &reference)).is_some() {
                return Err(format!("시트에 {reference} 칸이 두 번 있습니다. 파일은 바꾸지 않았습니다."));
            }
        }
        if rows.insert(row_no, state).is_some() {
            return Err(format!("시트에 {row_no}행이 두 번 있습니다. 파일은 바꾸지 않았습니다."));
        }
    }
    Ok(rows)
}

fn apply_one(
    rows: &mut BTreeMap<usize, RowState>,
    sheet_prefix: &str,
    columns: &[(usize, usize, String)],
    edit: &CellEdit,
    removed_formulas: &mut Vec<String>,
) -> Result<(), String> {
    let reference = cell_ref(edit.column, edit.row);
    let state = rows.entry(edit.row).or_insert_with(|| RowState {
        raw: String::new(),
        dirty: true,
        prefix: sheet_prefix.to_string(),
        attrs: Vec::new(),
        cells: BTreeMap::new(),
        extra: String::new(),
    });
    let kept: Vec<(String, String)> = match state.cells.get(&edit.column) {
        Some(existing) => {
            let cell = parse_document(existing)?;
            if cell.child("f").is_some() {
                removed_formulas.push(reference.clone());
            }
            // 값의 종류를 나타내는 속성만 버리고 서식 번호 등은 남긴다.
            cell.attrs
                .into_iter()
                .filter(|(k, _)| !matches!(k.as_str(), "r" | "t" | "cm" | "vm" | "ph"))
                .collect()
        }
        // 새 칸은 Excel 처럼 행 서식, 없으면 열 서식을 물려받는다.
        None => {
            let row_style = state
                .attrs
                .iter()
                .any(|(k, v)| k == "customFormat" && matches!(v.as_str(), "1" | "true"))
                .then(|| state.attrs.iter().find(|(k, _)| k == "s").map(|(_, v)| v.clone()))
                .flatten();
            row_style
                .or_else(|| {
                    columns
                        .iter()
                        .find(|(min, max, _)| (*min..=*max).contains(&edit.column))
                        .map(|(_, _, s)| s.clone())
                })
                .map(|s| vec![("s".to_string(), s)])
                .unwrap_or_default()
        }
    };
    let xml = cell_xml(&state.prefix, &reference, &kept, &edit.value);
    state.cells.insert(edit.column, xml);
    state.dirty = true;
    // `spans` 는 최적화 힌트일 뿐이고, 칸이 늘면 틀린 값이 된다.
    state.attrs.retain(|(k, _)| k != "spans");
    Ok(())
}

fn serialize_rows(rows: &BTreeMap<usize, RowState>) -> String {
    let mut out = String::new();
    for (row_no, state) in rows {
        if !state.dirty {
            out.push_str(&state.raw);
            continue;
        }
        let p = &state.prefix;
        out.push_str(&format!("<{p}row r=\"{row_no}\"{}>", attrs_text(&state.attrs)));
        for cell in state.cells.values() {
            out.push_str(cell);
        }
        out.push_str(&state.extra);
        out.push_str(&format!("</{p}row>"));
    }
    out
}

fn used_area(rows: &BTreeMap<usize, RowState>) -> Option<String> {
    let filled = rows.iter().filter(|(_, s)| !s.cells.is_empty());
    let (mut first_row, mut last_row, mut first_col, mut last_col) = (usize::MAX, 0, usize::MAX, 0);
    for (row, state) in filled {
        first_row = first_row.min(*row);
        last_row = last_row.max(*row);
        first_col = first_col.min(*state.cells.keys().next()?);
        last_col = last_col.max(*state.cells.keys().next_back()?);
    }
    (last_row > 0).then(|| {
        let (a, b) = (cell_ref(first_col, first_row), cell_ref(last_col, last_row));
        if a == b {
            a
        } else {
            format!("{a}:{b}")
        }
    })
}

/// 시트 XML 에 편집을 적용한다. `table_headers` 는 표의 머리글 범위 — 이름이 표 정의와
/// 어긋나면 파일이 손상되므로 바꾸지 않는다.
pub fn edit_sheet(
    xml: &str,
    edits: &[CellEdit],
    table_headers: &[((usize, usize), (usize, usize))],
) -> Result<SheetEdit, String> {
    let root = parse_document(xml)?;
    let sheet_data = root.child("sheetData").ok_or("시트에 sheetData 가 없습니다")?;
    for edit in edits {
        if table_headers.iter().any(|a| contains(*a, (edit.column, edit.row))) {
            return Err(format!(
                "{} 은(는) 표의 머리글 칸이라 바꾸면 파일이 손상됩니다. 파일은 바꾸지 않았습니다.",
                cell_ref(edit.column, edit.row)
            ));
        }
    }
    check_linked_formulas(&formula_links(sheet_data), edits)?;
    let mut rows = load_rows(sheet_data, xml)?;
    let columns = column_styles(&root);
    let mut removed_formulas = Vec::new();
    for edit in edits {
        apply_one(&mut rows, sheet_data.prefix(), &columns, edit, &mut removed_formulas)?;
    }
    // `<sheetData/>` 처럼 비어 있던 경우까지 한 형태로 다시 쓴다.
    let body = format!(
        "<{}{}>{}</{}>",
        sheet_data.name,
        attrs_text(&sheet_data.attrs),
        serialize_rows(&rows),
        sheet_data.name
    );
    let mut head = xml[..sheet_data.start].to_string();
    if let (Some(dimension), Some(area)) = (root.child("dimension"), used_area(&rows)) {
        if dimension.end <= sheet_data.start {
            let tag = format!("<{} ref=\"{area}\"/>", dimension.name);
            head.replace_range(dimension.start..dimension.end, &tag);
        }
    }
    let edited = format!("{head}{body}{}", &xml[sheet_data.end..]);
    parse_document(&edited).map_err(|e| format!("편집 결과를 검증하지 못했습니다: {e}"))?;
    Ok(SheetEdit { xml: edited, removed_formulas })
}

/// 열 때 전체를 다시 계산하도록 표시한다 — 바꾼 값을 참조하는 수식의 저장된 결과는 낡았다.
pub fn force_full_calculation(workbook_xml: &str) -> Result<String, String> {
    let root = parse_document(workbook_xml)?;
    let mut out = workbook_xml.to_string();
    if let Some(calc) = root.child("calcPr") {
        let mut attrs: Vec<(String, String)> =
            calc.attrs.iter().filter(|(k, _)| k != "fullCalcOnLoad").cloned().collect();
        attrs.push(("fullCalcOnLoad".into(), "1".into()));
        let tag = format!("<{}{}/>", calc.name, attrs_text(&attrs));
        out.replace_range(calc.start..calc.end, &tag);
        return Ok(out);
    }
    // 스키마 순서: sheets, functionGroups, externalReferences, definedNames, **calcPr**.
    let after = ["definedNames", "externalReferences", "functionGroups", "sheets"]
        .iter()
        .find_map(|name| root.child(name))
        .ok_or("workbook.xml 에 sheets 가 없습니다")?;
    out.insert_str(after.end, &format!("<{}calcPr fullCalcOnLoad=\"1\"/>", root.prefix()));
    Ok(out)
}

/// 지정한 속성 값이 `drop` 에 해당하는 자식 요소를 지운다 (관계·형식 선언 정리).
pub fn remove_children(xml: &str, drop: impl Fn(&Element) -> bool) -> Result<String, String> {
    let root = parse_document(xml)?;
    let mut out = xml.to_string();
    for child in root.children.iter().rev().filter(|c| drop(c)) {
        out.replace_range(child.start..child.end, "");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHEET: &str = concat!(
        r#"<?xml version="1.0"?><worksheet><dimension ref="A1:D7"/><cols><col min="5" max="5" style="9"/></cols><sheetData>"#,
        r#"<row r="2" spans="1:4"><c r="A2" s="2" t="s"><v>0</v></c><c r="B2" s="3"><v>1200</v></c><c r="D2" s="3"><f>B2*C2</f><v/></c></row>"#,
        r#"<row r="3"><c r="A3" t="s"><v>1</v></c></row>"#,
        r#"<row r="7"><c r="A7" t="s"><v>2</v></c><c r="B7" s="4"/><c r="C7" t="s"><v>3</v></c></row>"#,
        r#"</sheetData></worksheet>"#
    );

    fn text(column: usize, row: usize, value: &str) -> CellEdit {
        CellEdit { column, row, value: NewValue::Text(value.into()) }
    }

    fn strings() -> Vec<String> {
        vec!["사과".into(), "배".into(), "작성일".into(), "담당".into()]
    }

    fn value_at(xml: &str, reference: &str) -> Option<String> {
        let (column, row) = parse_cell_ref(reference).unwrap();
        read_cells(xml, &strings()).unwrap().into_iter().find(|c| c.column == column && c.row == row).map(|c| c.value)
    }

    #[test]
    fn blank_formatted_cell_does_not_swallow_neighbours() {
        assert_eq!(value_at(SHEET, "C7").as_deref(), Some("담당"));
        assert_eq!(value_at(SHEET, "B7").as_deref(), Some(""));
        let edited = edit_sheet(SHEET, &[text(2, 7, "2026-11-28")], &[]).unwrap();
        assert_eq!(value_at(&edited.xml, "B7").as_deref(), Some("2026-11-28"));
        assert_eq!(value_at(&edited.xml, "C7").as_deref(), Some("담당"));
        assert_eq!(value_at(&edited.xml, "A3").as_deref(), Some("배"));
        assert!(edited.xml.contains(r#"<c r="B7" s="4" t="inlineStr">"#), "{}", edited.xml);
    }

    #[test]
    fn style_is_kept_and_order_stays_ascending() {
        let edits = [
            CellEdit { column: 2, row: 2, value: NewValue::Number("1500".into()) },
            text(5, 2, "특가"),
            text(3, 2, "10"),
            text(1, 6, "소계"),
        ];
        let edited = edit_sheet(SHEET, &edits, &[]).unwrap();
        assert!(edited.xml.contains(r#"<c r="B2" s="3"><v>1500</v></c>"#), "{}", edited.xml);
        assert!(edited.xml.contains(r#"<c r="E2" s="9" t="inlineStr">"#), "열 서식 상속: {}", edited.xml);
        let order = |needle: &str| edited.xml.find(needle).unwrap();
        assert!(order(r#"r="B2""#) < order(r#"r="C2""#));
        assert!(order(r#"r="C2""#) < order(r#"r="D2""#));
        assert!(order(r#"r="D2""#) < order(r#"r="E2""#));
        assert!(order(r#"<row r="3""#) < order(r#"<row r="6""#));
        assert!(order(r#"<row r="6""#) < order(r#"<row r="7""#));
        assert!(edited.xml.contains(r#"<dimension ref="A2:E7"/>"#), "{}", edited.xml);
        assert!(!edited.xml.contains("spans="));
    }

    #[test]
    fn untouched_rows_are_byte_identical_and_formula_removal_is_reported() {
        let edited = edit_sheet(SHEET, &[text(4, 2, "x")], &[]).unwrap();
        assert_eq!(edited.removed_formulas, vec!["D2".to_string()]);
        assert!(edited.xml.contains(r#"<row r="3"><c r="A3" t="s"><v>1</v></c></row>"#));
        assert!(edited.xml.contains(r#"<c r="B7" s="4"/>"#));
    }

    #[test]
    fn linked_formulas_and_table_headers_are_refused() {
        let shared = concat!(
            r#"<worksheet><sheetData><row r="1"><c r="A1"><f t="shared" ref="A1:A2" si="0">1+1</f></c></row>"#,
            r#"<row r="2"><c r="A2"><f t="shared" si="0"/></c></row>"#,
            r#"<row r="3"><c r="A3"><f t="array" ref="A3:B3">SUM(1)</f></c><c r="B3"/></row></sheetData></worksheet>"#
        );
        assert!(edit_sheet(shared, &[text(1, 1, "x")], &[]).unwrap_err().contains("공유 수식"));
        assert!(edit_sheet(shared, &[text(1, 1, "x"), text(1, 2, "y")], &[]).is_ok());
        assert!(edit_sheet(shared, &[text(2, 3, "x")], &[]).unwrap_err().contains("배열 수식"));
        assert!(edit_sheet(SHEET, &[text(1, 2, "x")], &[((1, 2), (4, 2))]).unwrap_err().contains("머리글"));
    }

    #[test]
    fn numeric_entities_prefixes_and_empty_sheets() {
        let sheet = r#"<x:worksheet xmlns:x="u"><x:sheetData><x:row><x:c t="inlineStr"><x:is><x:t>&#54408;&#xBAA9;</x:t></x:is></x:c><x:c><x:v>3</x:v></x:c></x:row></x:sheetData></x:worksheet>"#;
        let cells = read_cells(sheet, &[]).unwrap();
        assert_eq!(cells[0].value, "품목");
        assert_eq!((cells[1].column, cells[1].row, cells[1].value.as_str()), (2, 1, "3"));
        let edited = edit_sheet(sheet, &[text(3, 1, "a<&>\u{1}b")], &[]).unwrap();
        assert!(edited.xml.contains("<x:c r=\"C1\" t=\"inlineStr\"><x:is><x:t xml:space=\"preserve\">a&lt;&amp;&gt;b</x:t>"), "{}", edited.xml);
        assert!(edited.xml.contains(r#"<x:c r="A1" t="inlineStr">"#), "암시적 위치를 명시: {}", edited.xml);
        let empty = r#"<worksheet><sheetData/></worksheet>"#;
        let edited = edit_sheet(empty, &[text(1, 1, "첫 칸")], &[]).unwrap();
        assert_eq!(read_cells(&edited.xml, &[]).unwrap()[0].value, "첫 칸");
    }

    #[test]
    fn calculation_flag_and_broken_xml() {
        let wb = r#"<workbook><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets><definedNames/></workbook>"#;
        let out = force_full_calculation(wb).unwrap();
        assert!(out.contains(r#"<definedNames/><calcPr fullCalcOnLoad="1"/>"#), "{out}");
        let again = force_full_calculation(&out).unwrap();
        assert_eq!(again.matches("fullCalcOnLoad").count(), 1);
        assert_eq!(workbook_sheets(wb).unwrap(), vec![("S".to_string(), "rId1".to_string())]);
        assert!(parse_document("<a><b></a>").is_err());
        assert!(parse_cell_ref("XFE1").is_none());
        assert!(parse_cell_ref("A0").is_none());
    }
}

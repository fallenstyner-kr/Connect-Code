//! `ppt_create` 의 배치 — 내용을 슬라이드에 앉힌다.
//!
//! 글꼴을 재지 못하므로 줄바꿈은 글자 폭 어림이다. 넘치는 것보다 일찍 넘기는 쪽이 낫게 넉넉히 잡는다.
//! 한 장에 안 들어가면 같은 제목에 "(2/3)" 을 붙인 다음 장으로 잇는다(49차 BUG-040).

use serde_json::{json, Value};

use crate::office::PPT_SLIDE_FIELDS;

const TOP: i64 = 457_200;
/// 내용이 내려갈 수 있는 끝 — 슬라이드 높이 6858000 에서 아래 여백을 뺀다.
const BOTTOM: i64 = 6_400_800;
const LEFT: i64 = 685_800;
const WIDTH: i64 = 10_820_400;
const EMU_PER_POINT: f64 = 12_700.0;
/// 글 상자 안쪽 여백(좌우 합 · 위아래 합).
const INSET_X: i64 = 182_880;
const INSET_Y: i64 = 91_440;
const BODY_SIZE: f64 = 18.0;
/// 한 표에 두는 열 — 넘으면 첫 열을 되풀이해 나눈다.
const MAX_COLUMNS: usize = 12;
/// 한 번에 만드는 슬라이드 수의 상한.
const MAX_SLIDES: usize = 500;

pub(crate) struct Deck {
    pub slides: Vec<String>,
    pub warnings: Vec<String>,
    /// 여러 장으로 나뉜 입력 슬라이드.
    pub split: Vec<Value>,
}

fn wide(c: char) -> bool {
    matches!(c as u32, 0x1100..=0x11ff | 0x2e80..=0x9fff | 0xac00..=0xd7ff | 0xf900..=0xfaff | 0xfe30..=0xfe4f
        | 0xff00..=0xff60 | 0xffe0..=0xffe6 | 0x1f300..=0x1faff | 0x20000..=0x3ffff)
}

/// 글자 폭(글꼴 크기의 배수).
fn em(c: char) -> f64 {
    match c {
        _ if wide(c) => 1.0,
        ' ' => 0.3,
        'i' | 'l' | 'j' | 'f' | 't' | 'r' | 'I' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' | '(' | ')' | '[' | ']' => 0.36,
        'M' | 'W' | 'm' | '@' | '%' => 0.95,
        '\t' => 2.0,
        c if c.is_ascii_uppercase() || c.is_ascii_digit() => 0.68,
        _ => 0.56,
    }
}

/// 화면의 한 줄. `hard` 는 원문의 줄바꿈에서 끝났다는 뜻이다.
struct Line {
    text: String,
    hard: bool,
}

/// `width` EMU 상자에서 `size` pt 글이 접히는 모양.
fn wrap(text: &str, size: f64, bold: bool, width: i64) -> Vec<Line> {
    let room = ((width - INSET_X).max(91_440) as f64 / EMU_PER_POINT) / (size * if bold { 1.06 } else { 1.0 });
    let mut lines = Vec::new();
    for hard_line in text.split('\n') {
        let mut current = String::new();
        let mut used = 0.0;
        // 낱말은 뒤 빈칸까지 한 덩어리, 전각 글자는 하나씩.
        let mut tokens: Vec<String> = Vec::new();
        let mut open = false;
        for c in hard_line.chars() {
            match tokens.last_mut() {
                Some(token) if open && !wide(c) => token.push(c),
                _ => tokens.push(c.to_string()),
            }
            open = !wide(c) && c != ' ';
        }
        for token in tokens {
            let visible: f64 = token.trim_end().chars().map(em).sum();
            if used + visible > room && !current.is_empty() {
                lines.push(Line { text: std::mem::take(&mut current), hard: false });
                used = 0.0;
            }
            for c in token.chars() {
                // 한 줄보다 긴 낱말은 글자에서 끊는다.
                if visible > room && used + em(c) > room && !current.is_empty() {
                    lines.push(Line { text: std::mem::take(&mut current), hard: false });
                    used = 0.0;
                }
                current.push(c);
                used += em(c);
            }
        }
        lines.push(Line { text: current, hard: true });
    }
    lines
}

fn join(lines: &[Line]) -> String {
    let mut out = String::new();
    for (index, line) in lines.iter().enumerate() {
        out.push_str(&line.text);
        if line.hard && index + 1 < lines.len() {
            out.push('\n');
        }
    }
    out
}

fn line_height(text: &str, size: f64) -> i64 {
    // 한글 글꼴은 줄 간격이 더 넓다.
    let spacing = if text.chars().any(wide) { 1.36 } else { 1.22 };
    (size * spacing * EMU_PER_POINT) as i64
}

/// 숫자·참거짓도 글이다. 객체·배열은 글이 아니다.
fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.replace("\r\n", "\n").replace('\r', "\n")),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// `bullets`·`body` — 글 하나거나 글의 배열.
fn texts(slide: &Value, field: &str, number: usize, warnings: &mut Vec<String>) -> Vec<String> {
    let items: Vec<Value> = match slide.get(field) {
        None | Some(Value::Null) => return Vec::new(),
        Some(Value::Array(items)) => items.clone(),
        Some(Value::String(s)) => s.lines().map(|l| json!(l)).collect(),
        Some(other) => vec![other.clone()],
    };
    let mut out = Vec::new();
    for item in &items {
        match scalar(item) {
            Some(text) => out.push(text),
            None if item.is_null() => {}
            None => warnings.push(format!("slide {number}: a '{field}' item that is not text was left out: {item}")),
        }
    }
    out
}

struct Table {
    header: Option<Vec<String>>,
    rows: Vec<Vec<String>>,
}

/// `table` — `{ headers?: [...], rows: [[...]] }` 또는 행의 배열.
fn table_of(slide: &Value, number: usize, warnings: &mut Vec<String>) -> Option<Table> {
    let cell = |v: &Value| scalar(v).unwrap_or_else(|| if v.is_null() { String::new() } else { v.to_string() });
    let row = |v: &Value| match v {
        Value::Array(cells) => cells.iter().map(cell).collect(),
        other => vec![cell(other)],
    };
    let table = slide.get("table").filter(|t| !t.is_null())?;
    let (header, rows) = match table {
        Value::Array(rows) => (None, rows.iter().map(row).collect::<Vec<Vec<String>>>()),
        _ => (
            table.get("headers").filter(|h| h.is_array()).map(row),
            table.get("rows").and_then(Value::as_array).map(|r| r.iter().map(row).collect()).unwrap_or_default(),
        ),
    };
    if header.is_none() && rows.is_empty() {
        warnings.push(format!("slide {number}: the table has no 'headers' or 'rows' and was left out"));
        return None;
    }
    Some(Table { header, rows })
}

/// 한 장의 몸통. 모양 번호는 장마다 2부터.
#[derive(Default)]
struct Page {
    shapes: String,
    count: u32,
}

impl Page {
    fn id(&mut self) -> u32 {
        self.count += 1;
        self.count + 1
    }
}

struct Flow {
    pages: Vec<Page>,
    /// 새 장에서 내용이 시작하는 높이.
    start: i64,
    y: i64,
}

impl Flow {
    fn room(&self) -> i64 {
        BOTTOM - self.y
    }

    fn fresh(&self) -> bool {
        self.y == self.start
    }

    fn turn(&mut self) {
        self.pages.push(Page::default());
        self.y = self.start;
    }

    fn page(&mut self) -> &mut Page {
        // `pages` 는 비지 않는다 — 만들 때 한 장을 넣는다.
        self.pages.last_mut().expect("at least one page")
    }

    fn text_box(&mut self, name: &str, height: i64, gap: i64, paragraphs: &str) {
        let y = self.y;
        let page = self.page();
        let sid = page.id();
        page.shapes.push_str(&text_shape(sid, name, y, height, paragraphs));
        self.y += height + gap;
    }
}

fn run(text: &str, size: f64, bold: bool) -> String {
    let bold = if bold { " b=\"1\"" } else { "" };
    let properties = format!("lang=\"ko-KR\" sz=\"{}\"{bold} dirty=\"0\"", (size * 100.0) as u32);
    text.split('\n')
        .map(|part| format!("<a:r><a:rPr {properties}/><a:t>{}</a:t></a:r>", crate::xlsx::escape_text(part)))
        .collect::<Vec<_>>()
        .join("<a:br/>")
}

fn paragraph(text: &str, size: f64, bold: bool) -> String {
    format!("<a:p>{}</a:p>", run(text, size, bold))
}

fn text_shape(sid: u32, name: &str, y: i64, height: i64, paragraphs: &str) -> String {
    format!(
        "<p:sp><p:nvSpPr><p:cNvPr id=\"{sid}\" name=\"{name} {sid}\"/><p:cNvSpPr txBox=\"1\"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"{LEFT}\" y=\"{y}\"/><a:ext cx=\"{WIDTH}\" cy=\"{height}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr wrap=\"square\"/><a:lstStyle/>{paragraphs}</p:txBody></p:sp>"
    )
}

/// 불릿 — 하나에 상자 하나. 한 장보다 길면 줄에서 나눈다.
fn place_bullet(flow: &mut Flow, text: &str) {
    let mut lines = wrap(text, BODY_SIZE, false, WIDTH);
    let step = line_height(text, BODY_SIZE);
    loop {
        let height = (lines.len() as i64 * step + INSET_Y).max(548_640);
        if height <= flow.room() {
            flow.text_box("Body", height, 31_360, &paragraph(&join(&lines), BODY_SIZE, false));
            return;
        }
        if !flow.fresh() {
            flow.turn();
            continue;
        }
        let fit = (((flow.room() - INSET_Y) / step).max(1) as usize).min(lines.len());
        let rest = lines.split_off(fit);
        let height = fit as i64 * step + INSET_Y;
        flow.text_box("Body", height, 31_360, &paragraph(&join(&lines), BODY_SIZE, false));
        if rest.is_empty() {
            return;
        }
        lines = rest;
        flow.turn();
    }
}

/// 본문 — 한 상자에 문단마다 한 줄. 넘치면 다음 장의 상자로.
fn place_body(flow: &mut Flow, body: &[String]) {
    let mut paragraphs = String::new();
    let mut height = INSET_Y;
    for text in body.iter().flat_map(|t| t.split('\n')) {
        let mut lines = wrap(text, BODY_SIZE, false, WIDTH);
        let step = line_height(text, BODY_SIZE);
        while !lines.is_empty() {
            let fit = ((flow.room() - height) / step).max(0) as usize;
            if fit >= lines.len() {
                paragraphs.push_str(&paragraph(&join(&lines), BODY_SIZE, false));
                height += lines.len() as i64 * step;
                break;
            }
            // 새 장에도 안 들어가는 긴 문단만 쪼갠다.
            if paragraphs.is_empty() && flow.fresh() {
                let rest = lines.split_off(fit.max(1).min(lines.len()));
                height += lines.len() as i64 * step;
                paragraphs.push_str(&paragraph(&join(&lines), BODY_SIZE, false));
                lines = rest;
                if lines.is_empty() {
                    break;
                }
            }
            if !paragraphs.is_empty() {
                flow.text_box("Text", height, 180_000, &std::mem::take(&mut paragraphs));
                height = INSET_Y;
            }
            flow.turn();
        }
    }
    if !paragraphs.is_empty() {
        flow.text_box("Text", height, 180_000, &paragraphs);
    }
}

struct Grid {
    size: f64,
    columns: usize,
    width: i64,
}

impl Grid {
    fn row_height(&self, cells: &[Vec<Line>]) -> i64 {
        let tallest = cells.iter().map(|lines| lines.len() as i64 * line_height(&join(lines), self.size)).max().unwrap_or(0);
        (tallest + INSET_Y).max(370_840)
    }

    fn cells(&self, row: &[String]) -> Vec<Vec<Line>> {
        // Q-07: 열 수는 가장 긴 행 기준 — 모자란 칸은 빈 칸으로 채운다.
        (0..self.columns).map(|c| wrap(row.get(c).map_or("", String::as_str), self.size, false, self.width)).collect()
    }

    fn row_xml(&self, cells: &[Vec<Line>], height: i64) -> String {
        let cells: String = cells
            .iter()
            .map(|lines| {
                format!("<a:tc><a:txBody><a:bodyPr/><a:lstStyle/>{}</a:txBody><a:tcPr/></a:tc>", paragraph(&join(lines), self.size, false))
            })
            .collect();
        format!("<a:tr h=\"{height}\">{cells}</a:tr>")
    }

    fn frame(&self, flow: &mut Flow, rows: &str, height: i64) {
        let grid: String = (0..self.columns).map(|_| format!("<a:gridCol w=\"{}\"/>", self.width)).collect();
        let y = flow.y;
        let page = flow.page();
        let sid = page.id();
        page.shapes.push_str(&format!(
            "<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id=\"{sid}\" name=\"Table {sid}\"/><p:cNvGraphicFramePr><a:graphicFrameLocks noGrp=\"1\"/></p:cNvGraphicFramePr><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x=\"{LEFT}\" y=\"{y}\"/><a:ext cx=\"{WIDTH}\" cy=\"{height}\"/></p:xfrm><a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/table\"><a:tbl><a:tblPr firstRow=\"1\" bandRow=\"1\"/><a:tblGrid>{grid}</a:tblGrid>{rows}</a:tbl></a:graphicData></a:graphic></p:graphicFrame>"
        ));
        flow.y += height + 180_000;
    }
}

/// 표 — 행을 채우다 넘치면 다음 장에 머리글을 되풀이해 잇는다.
fn place_table(flow: &mut Flow, table: &Table) {
    let columns = table.rows.iter().chain(&table.header).map(Vec::len).max().unwrap_or(1).max(1);
    let grid = Grid {
        size: if columns > 8 { 11.0 } else { 14.0 },
        columns,
        width: WIDTH / columns as i64,
    };
    let mut header = table.header.as_ref().map(|h| grid.cells(h));
    // 되풀이하는 머리글은 장의 절반까지. 더 크면 첫 행처럼 싣고, 넘치면 줄에서 나눈다.
    let repeat = header
        .as_ref()
        .map(|cells| (cells, grid.row_height(cells)))
        .filter(|(_, h)| *h <= (BOTTOM - flow.start) / 2)
        .map(|(cells, h)| (grid.row_xml(cells, h), h));
    if repeat.is_some() {
        header = None;
    }
    let (mut rows, mut height) = repeat.clone().unwrap_or_default();
    let mut filled = false;
    for mut cells in header.into_iter().chain(table.rows.iter().map(|row| grid.cells(row))) {
        loop {
            let need = grid.row_height(&cells);
            if height + need <= flow.room() {
                rows.push_str(&grid.row_xml(&cells, need));
                height += need;
                filled = true;
                break;
            }
            if filled {
                grid.frame(flow, &rows, height);
            }
            if filled || !flow.fresh() {
                flow.turn();
                (rows, height) = repeat.clone().unwrap_or_default();
                filled = false;
                continue;
            }
            // 한 장보다 긴 행은 줄에서 나눈다.
            let step = cells.iter().map(|l| line_height(&join(l), grid.size)).max().unwrap_or(1).max(1);
            let fit = ((flow.room() - height - INSET_Y) / step).max(1) as usize;
            let mut rest = Vec::with_capacity(cells.len());
            for lines in &mut cells {
                let tail = if lines.len() > fit { lines.split_off(fit) } else { Vec::new() };
                rest.push(tail);
            }
            let part = grid.row_height(&cells);
            rows.push_str(&grid.row_xml(&cells, part));
            height += part;
            filled = true;
            if rest.iter().all(Vec::is_empty) {
                break;
            }
            cells = rest;
            grid.frame(flow, &rows, height);
            flow.turn();
            (rows, height) = repeat.clone().unwrap_or_default();
            filled = false;
        }
    }
    if filled || table.rows.is_empty() {
        if height > flow.room() && !flow.fresh() {
            flow.turn();
        }
        grid.frame(flow, &rows, height);
    }
}

/// 열이 많은 표는 첫 열을 되풀이하며 옆으로 나눈다.
fn column_groups(table: Table) -> Vec<Table> {
    let columns = table.rows.iter().chain(&table.header).map(Vec::len).max().unwrap_or(0);
    if columns <= MAX_COLUMNS {
        return vec![table];
    }
    let pick = |row: &[String], from: usize| -> Vec<String> {
        std::iter::once(0)
            .chain(from..(from + MAX_COLUMNS - 1).min(columns))
            .map(|c| row.get(c).cloned().unwrap_or_default())
            .collect()
    };
    (1..columns)
        .step_by(MAX_COLUMNS - 1)
        .map(|from| Table {
            header: table.header.as_ref().map(|h| pick(h, from)),
            rows: table.rows.iter().map(|r| pick(r, from)).collect(),
        })
        .collect()
}

/// 제목의 글꼴 크기와 상자 높이. 너무 길면 줄여 담고, 그래도 안 되면 본문으로 보낼 원문을 돌려준다.
fn title_layout(title: &str) -> (String, f64, i64, Option<String>) {
    // 나눈 장의 번호까지 넣어 잰다.
    let measured = format!("{title} (10/10)");
    for (size, limit) in [(28.0, 3usize), (20.0, 4), (14.0, 5)] {
        let lines = wrap(&measured, size, true, WIDTH);
        if lines.len() <= limit {
            let height = lines.len() as i64 * line_height(title, size) + INSET_Y;
            return (title.to_string(), size, height.max(914_400), None);
        }
    }
    let mut lines = wrap(title, 14.0, true, WIDTH);
    lines.truncate(3);
    let short = format!("{}…", join(&lines).trim_end());
    let height = 5 * line_height(title, 14.0) + INSET_Y;
    (short, 14.0, height.max(914_400), Some(title.to_string()))
}

fn slide_xml(shapes: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"0\" cy=\"0\"/><a:chOff x=\"0\" y=\"0\"/><a:chExt cx=\"0\" cy=\"0\"/></a:xfrm></p:grpSpPr>{shapes}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"
    )
}

pub(crate) fn build(slides: &[Value]) -> Result<Deck, String> {
    let mut deck = Deck { slides: Vec::new(), warnings: Vec::new(), split: Vec::new() };
    for (index, slide) in slides.iter().enumerate() {
        let number = index + 1;
        let Some(object) = slide.as_object() else {
            return Err(format!("slide {number} must be an object with {}", PPT_SLIDE_FIELDS.join(", ")));
        };
        // RC5-14(실행 QA 5차): 모르는 필드를 말없이 버리지 않고 결과에 알린다.
        for key in object.keys().filter(|k| !PPT_SLIDE_FIELDS.contains(&k.as_str())) {
            deck.warnings.push(format!(
                "slide {number}: ignored unsupported field '{key}' (supported: {})",
                PPT_SLIDE_FIELDS.join(", ")
            ));
        }
        let title = match slide.get("title") {
            Some(value) if !value.is_null() => scalar(value).unwrap_or_else(|| {
                deck.warnings.push(format!("slide {number}: 'title' is not text and was left out: {value}"));
                String::new()
            }),
            _ => String::new(),
        };
        let bullets = texts(slide, "bullets", number, &mut deck.warnings);
        let mut body = texts(slide, "body", number, &mut deck.warnings);
        let table = table_of(slide, number, &mut deck.warnings);

        let (shown_title, title_size, title_height, long_title) = title_layout(&title);
        if let Some(full) = long_title {
            deck.warnings.push(format!("slide {number}: the title is too long for a title; it is shortened and repeated in full in the body"));
            body.insert(0, full);
        }
        let start = if title.is_empty() { TOP } else { TOP + title_height + 152_400 };
        let mut flow = Flow { pages: vec![Page::default()], start, y: start };
        for bullet in &bullets {
            place_bullet(&mut flow, bullet);
        }
        if !body.is_empty() {
            place_body(&mut flow, &body);
        }
        for part in table.into_iter().flat_map(column_groups) {
            place_table(&mut flow, &part);
        }

        let total = flow.pages.len();
        if deck.slides.len() + total > MAX_SLIDES {
            return Err(format!("this content needs more than {MAX_SLIDES} slides — send less, or put the data in a spreadsheet"));
        }
        if total > 1 {
            deck.split.push(json!({ "slide": number, "title": shown_title, "slidesUsed": total }));
        }
        for (page_index, mut page) in flow.pages.into_iter().enumerate() {
            let suffix = if total > 1 { format!("({}/{total})", page_index + 1) } else { String::new() };
            let heading = format!("{shown_title} {suffix}").trim().to_string();
            if !heading.is_empty() {
                let sid = page.id();
                let height = if title.is_empty() { 0 } else { title_height };
                // 제목 없는 내용의 이어지는 번호는 아래 여백에 둔다.
                let shape = if title.is_empty() {
                    text_shape(sid, "Page", BOTTOM, 365_760, &paragraph(&heading, 12.0, false))
                } else {
                    text_shape(sid, "Title", TOP, height, &paragraph(&heading, title_size, true))
                };
                page.shapes.insert_str(0, &shape);
            }
            deck.slides.push(slide_xml(&page.shapes));
        }
    }
    Ok(deck)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 모양마다 (아래 끝, 글) — 슬라이드 밖으로 나간 것이 없는지 본다.
    fn shapes(xml: &str) -> Vec<(i64, i64)> {
        let number = |s: &str| s.split('"').next().unwrap_or("0").parse::<i64>().unwrap_or(0);
        xml.split("<a:off x=\"")
            .skip(2)
            .map(|part| {
                let y = number(part.split("y=\"").nth(1).unwrap_or(""));
                let cy = number(part.split("cy=\"").nth(1).unwrap_or(""));
                (y, y + cy)
            })
            .collect()
    }

    fn assert_on_slide(deck: &Deck) {
        for (index, xml) in deck.slides.iter().enumerate() {
            for (top, bottom) in shapes(xml) {
                assert!(top >= 0 && bottom <= 6_858_000, "slide {} shape {top}..{bottom}", index + 1);
            }
        }
    }

    #[test]
    fn many_bullets_and_long_rows_continue_on_numbered_slides() {
        let bullets: Vec<Value> = (1..=40).map(|i| json!(format!("항목 {i}"))).collect();
        let deck = build(&[json!({ "title": "분기 보고", "bullets": bullets })]).expect("deck");
        assert!(deck.slides.len() >= 4, "{}", deck.slides.len());
        assert_on_slide(&deck);
        let all = deck.slides.concat();
        for i in 1..=40 {
            assert_eq!(all.matches(&format!("<a:t>항목 {i}</a:t>")).count(), 1, "item {i}");
        }
        assert!(deck.slides[1].contains(&format!("분기 보고 (2/{})", deck.slides.len())));
        assert_eq!(deck.split.len(), 1);

        let rows: Vec<Value> = (1..=60).map(|i| json!([i, "값 ".repeat(20)])).collect();
        let deck = build(&[json!({ "title": "표", "table": { "headers": ["번호", "설명"], "rows": rows } })]).expect("deck");
        assert!(deck.slides.len() > 3);
        assert_on_slide(&deck);
        assert!(deck.slides.iter().all(|s| s.contains("<a:t>번호</a:t>")), "header repeats");
        let all = deck.slides.concat();
        assert!((1..=60).all(|i| all.matches(&format!("<a:t>{i}</a:t>")).count() == 1));
    }

    #[test]
    fn numbers_are_text_and_one_huge_paragraph_is_cut_at_lines() {
        let long = "word ".repeat(2000);
        let deck = build(&[json!({ "title": 2026, "bullets": [1, true] }), json!({ "body": long.clone() }), json!({ "title": "t", "bullets": [long] })])
            .expect("deck");
        assert_on_slide(&deck);
        assert!(deck.slides[0].contains("<a:t>2026</a:t>") && deck.slides[0].contains("<a:t>1</a:t>") && deck.slides[0].contains("<a:t>true</a:t>"));
        assert!(deck.warnings.is_empty(), "{:?}", deck.warnings);
        // 잘린 곳 없이 모든 낱말이 남는다.
        assert_eq!(deck.slides.concat().matches("word").count(), 4000);
    }

    #[test]
    fn a_header_taller_than_a_slide_is_cut_like_a_row() {
        let mut headers: Vec<Value> = (0..30).map(|i| json!(format!("h{i}"))).collect();
        headers[0] = json!("머리글 ".repeat(100));
        let wide = json!({ "table": { "headers": headers, "rows": [["r1"], ["r2"]] } });
        let tall = json!({ "table": { "headers": ["줄\n".repeat(60)], "rows": [["r1"], ["r2"]] } });
        // 넓은 표는 열 묶음 3개로 나뉘고 첫 열(긴 머리글과 r1)은 묶음마다 되풀이된다.
        for (table, mark, count, groups) in [(wide, "머", 100, 3), (tall, "줄", 60, 1)] {
            let deck = build(&[table]).expect("deck");
            assert_on_slide(&deck);
            let all = deck.slides.concat();
            assert_eq!(all.matches(mark).count(), count * groups, "{mark}");
            assert_eq!(all.matches("<a:t>r1</a:t>").count(), groups);
        }
    }

    #[test]
    fn wide_tables_split_their_columns_and_a_row_taller_than_a_slide_is_cut() {
        let row: Vec<Value> = (0..30).map(|i| json!(format!("c{i}"))).collect();
        let deck = build(&[json!({ "table": { "rows": [row] } })]).expect("deck");
        assert_on_slide(&deck);
        let all = deck.slides.concat();
        assert!((1..30).all(|i| all.matches(&format!("<a:t>c{i}</a:t>")).count() == 1));
        let deck = build(&[json!({ "title": "t", "table": { "headers": ["h"], "rows": [["줄\n".repeat(80)]] } })]).expect("deck");
        assert_on_slide(&deck);
        assert_eq!(deck.slides.concat().matches("<a:t>줄</a:t>").count(), 80);
    }
}

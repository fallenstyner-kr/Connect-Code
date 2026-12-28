//! PDF 글 읽기 — 객체 스트림 · 필터 · 쪽 나무 · 글꼴 표를 해석한다 (49차 BUG-009).
//!
//! 원칙 하나: **옮길 수 없는 글자를 그럴듯한 글자로 바꾸지 않는다.** `�` 로 남기고 센다.
//! 숫자가 조용히 틀리는 것보다 "못 읽었다" 가 낫다.
//!
//! 교차 참조표를 믿지 않고 파일을 앞에서부터 훑는다 — 뒤에 덧붙인 판이 앞의 것을 덮고,
//! 잘렸거나 표가 어긋난 파일도 읽힌다.
//!
//! 훑을 때는 객체의 자리만 적고 값은 처음 쓸 때 해석한다 — 큰 파일도 읽는 쪽에 드는 만큼만 든다.
//!
//! 작은 파일도 압축과 참조로 얼마든지 크게 부풀릴 수 있으므로 문서 하나에 [`Budget`] 하나를 둔다.
//! 몫이 다한 뒤에 읽은 쪽은 글을 내지 않고 못 읽었다고 알린다([`Cut`]). 훑기를 끝내지 못했으면
//! 뒤에 덧붙인 판을 놓쳤을 수 있어 문서를 통째로 거절한다.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

const MAX_DEPTH: usize = 64;
const MAX_STREAM: usize = 64 * 1024 * 1024;
const MAX_DECODED_TOTAL: usize = 384 * 1024 * 1024;
const MAX_PAGES: usize = 20_000;
/// 자리를 적어 두는 객체 수와, 풀어서 들고 있는 객체 스트림의 바이트.
const MAX_OBJECTS: usize = 1_500_000;
const MAX_PACK_BYTES: usize = 128 * 1024 * 1024;
/// 한 쪽에서 실행하는 내용(양식 반복 호출 포함)의 상한.
const MAX_PAGE_BYTES: usize = 96 * 1024 * 1024;
const MAX_PAGE_FRAGMENTS: usize = 200_000;
const UNREADABLE: char = '\u{fffd}';

/// 해석해서 붙들고 있는 값의 수 · 문자열과 글꼴 표의 바이트 · 뽑은 글의 바이트.
const MAX_VALUES: usize = 3_000_000;
const MAX_KEPT_BYTES: usize = 96 * 1024 * 1024;
const MAX_TEXT_BYTES: usize = 32 * 1024 * 1024;
/// 일의 양(읽은 바이트 · 되풀이 횟수)과, 그것으로 못 잡는 경우의 시간 상한.
const MAX_WORK: u64 = 800_000_000;
const TIME_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);
/// 쪽 내용 · CMap 의 객체 하나가 담는 값 수.
const MAX_CONTENT_VALUES: usize = 400_000;
/// CMap 의 글자 하나가 옮겨 가는 글의 길이(UTF-16) — 합자도 몇 글자다.
const MAX_TARGET_UNITS: usize = 32;
/// 글꼴 하나의 코드 표를 펼치는 횟수.
const MAX_CMAP_STEPS: usize = 400_000;
const MAX_WIDTH_STEPS: usize = 200_000;

// ---------------------------------------------------------------- 몫

/// 몫이 다해 읽지 못한 까닭.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cut {
    Time,
    Size,
}

struct Budget {
    values: Cell<usize>,
    kept: Cell<usize>,
    text: Cell<usize>,
    work: Cell<u64>,
    /// 시계를 마지막으로 본 뒤에 한 일.
    unchecked: Cell<u64>,
    deadline: Instant,
    /// 무엇이든 다해서 덜 읽었다.
    short: Cell<bool>,
    /// 몫이나 시간이 다했다 — 뒤에 읽는 것은 믿을 수 없다.
    spent: Cell<Option<Cut>>,
}

impl Budget {
    fn new() -> Self {
        Budget {
            values: Cell::new(MAX_VALUES),
            kept: Cell::new(MAX_KEPT_BYTES),
            text: Cell::new(MAX_TEXT_BYTES),
            work: Cell::new(MAX_WORK),
            unchecked: Cell::new(0),
            deadline: Instant::now() + TIME_LIMIT,
            short: Cell::new(false),
            spent: Cell::new(None),
        }
    }

    fn exhaust(&self, why: Cut) {
        self.short.set(true);
        self.spent.set(self.spent.get().or(Some(why)));
    }

    /// 일 `units` 만큼 — 몫이나 시간이 다했으면 `false`.
    fn work(&self, units: usize) -> bool {
        let units = units as u64;
        let Some(left) = self.work.get().checked_sub(units) else {
            self.work.set(0);
            self.exhaust(Cut::Size);
            return false;
        };
        self.work.set(left);
        let since = self.unchecked.get().saturating_add(units);
        if since < 1 << 16 {
            self.unchecked.set(since);
        } else if Instant::now() < self.deadline {
            self.unchecked.set(0);
        } else {
            self.work.set(0);
            self.exhaust(Cut::Time);
            return false;
        }
        true
    }

    fn take(&self, from: &Cell<usize>, amount: usize) -> bool {
        match from.get().checked_sub(amount) {
            Some(left) => {
                from.set(left);
                true
            }
            None => {
                from.set(0);
                self.exhaust(Cut::Size);
                false
            }
        }
    }
}

// ---------------------------------------------------------------- 객체

type Dict = HashMap<String, Obj>;

#[derive(Debug, Clone)]
enum Obj {
    Null,
    Bool(#[allow(dead_code)] bool),
    Num(f64),
    Str(Vec<u8>),
    Name(String),
    Array(Vec<Obj>),
    Dict(Dict),
    Ref(u32),
    /// 사전과 원본 안의 내용 범위.
    Stream(Dict, usize, usize),
    /// 내용 스트림의 연산자 · 닫는 괄호.
    Op(String),
}

impl Obj {
    fn num(&self) -> Option<f64> {
        match self {
            Obj::Num(n) => Some(*n),
            _ => None,
        }
    }
    fn name(&self) -> Option<&str> {
        match self {
            Obj::Name(n) => Some(n),
            _ => None,
        }
    }
    fn array(&self) -> Option<&[Obj]> {
        match self {
            Obj::Array(a) => Some(a),
            _ => None,
        }
    }
    fn dict(&self) -> Option<&Dict> {
        match self {
            Obj::Dict(d) | Obj::Stream(d, _, _) => Some(d),
            _ => None,
        }
    }
}

fn is_space(b: u8) -> bool {
    matches!(b, 0 | b'\t' | b'\n' | 0x0c | b'\r' | b' ')
}

fn is_delimiter(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

struct Lexer<'a, 'b> {
    data: &'a [u8],
    at: usize,
    budget: &'b Budget,
    /// 몫에서 이미 뺀 위치.
    charged: usize,
    /// 지금까지 만든 값 수 · 문자열 바이트와 그 상한 — 넘으면 `None`.
    values: usize,
    bytes: usize,
    max_values: usize,
    max_bytes: usize,
    /// 문서에 남길 객체를 읽는다 — 상한을 넘으면 문서의 몫이 다한 것이다.
    document: bool,
}

impl<'a, 'b> Lexer<'a, 'b> {
    /// 문서에 남길 객체를 읽는다 — 상한은 문서의 남은 몫.
    fn new(data: &'a [u8], at: usize, budget: &'b Budget) -> Self {
        let at = at.min(data.len());
        let (max_values, max_bytes) = (budget.values.get(), budget.kept.get());
        Lexer { data, at, budget, charged: at, values: 0, bytes: 0, max_values, max_bytes, document: true }
    }

    /// 읽고 버리는 내용(쪽 내용 · CMap)을 읽는다.
    fn transient(data: &'a [u8], budget: &'b Budget) -> Self {
        Lexer { max_values: MAX_CONTENT_VALUES, max_bytes: MAX_PAGE_BYTES, document: false, ..Self::new(data, 0, budget) }
    }

    fn charge(&mut self) -> bool {
        let spent = self.at.saturating_sub(self.charged);
        self.charged = self.at;
        self.budget.work(spent + 1)
    }

    fn over(&self) {
        if self.document {
            self.budget.exhaust(Cut::Size);
        } else {
            self.budget.short.set(true);
        }
    }

    fn string(&mut self, value: Vec<u8>) -> Option<Obj> {
        self.bytes = self.bytes.saturating_add(value.len());
        if !self.charge() || self.bytes > self.max_bytes {
            self.over();
            return None;
        }
        Some(Obj::Str(value))
    }

    fn skip_space(&mut self) {
        while let Some(&b) = self.data.get(self.at) {
            if is_space(b) {
                self.at += 1;
            } else if b == b'%' {
                while self.data.get(self.at).is_some_and(|b| !matches!(b, b'\r' | b'\n')) {
                    self.at += 1;
                }
            } else {
                break;
            }
        }
    }

    fn word(&mut self) -> &'a [u8] {
        let start = self.at;
        while self.data.get(self.at).is_some_and(|b| !is_space(*b) && !is_delimiter(*b)) {
            self.at += 1;
        }
        &self.data[start..self.at]
    }

    /// 다음 객체나 연산자. 끝이거나 너무 깊으면 `None`.
    fn next(&mut self, depth: usize) -> Option<Obj> {
        if depth > MAX_DEPTH || !self.charge() {
            return None;
        }
        self.skip_space();
        let b = *self.data.get(self.at)?;
        self.values += 1;
        if self.values > self.max_values {
            self.over();
            return None;
        }
        match b {
            b'/' => {
                self.at += 1;
                let name = decode_name(self.word());
                self.bytes = self.bytes.saturating_add(name.len());
                Some(Obj::Name(name))
            }
            b'(' => {
                let value = self.literal();
                self.string(value)
            }
            b'<' if self.data.get(self.at + 1) == Some(&b'<') => {
                self.at += 2;
                let mut dict = Dict::new();
                loop {
                    match self.next(depth + 1)? {
                        Obj::Op(op) if op == ">>" => break,
                        Obj::Name(key) => match self.next(depth + 1)? {
                            Obj::Op(op) if op == ">>" => break,
                            value => {
                                dict.insert(key, value);
                            }
                        },
                        _ => {}
                    }
                }
                Some(Obj::Dict(dict))
            }
            b'<' => {
                let value = hex(self.data, &mut self.at);
                self.string(value)
            }
            b'>' if self.data.get(self.at + 1) == Some(&b'>') => {
                self.at += 2;
                Some(Obj::Op(">>".into()))
            }
            b'[' => {
                self.at += 1;
                let mut items = Vec::new();
                loop {
                    match self.next(depth + 1)? {
                        Obj::Op(op) if op == "]" => break,
                        item => items.push(item),
                    }
                }
                Some(Obj::Array(items))
            }
            b']' | b'{' | b'}' | b')' | b'>' => {
                self.at += 1;
                Some(Obj::Op((b as char).to_string()))
            }
            b'+' | b'-' | b'.' | b'0'..=b'9' => {
                let word = self.word();
                let number = std::str::from_utf8(word).ok().and_then(|w| w.parse::<f64>().ok()).filter(|n| n.is_finite());
                let Some(number) = number else {
                    return Some(Obj::Num(0.0));
                };
                // `12 0 R` — 참조.
                if word.iter().all(u8::is_ascii_digit) {
                    let save = self.at;
                    self.skip_space();
                    let generation = self.word();
                    if !generation.is_empty() && generation.iter().all(u8::is_ascii_digit) {
                        self.skip_space();
                        if self.word() == b"R" {
                            return Some(Obj::Ref(number as u32));
                        }
                    }
                    self.at = save;
                }
                Some(Obj::Num(number))
            }
            _ => {
                let word = self.word();
                if word.is_empty() {
                    self.at += 1;
                    return Some(Obj::Null);
                }
                Some(match word {
                    b"true" => Obj::Bool(true),
                    b"false" => Obj::Bool(false),
                    b"null" => Obj::Null,
                    other => Obj::Op(String::from_utf8_lossy(other).into_owned()),
                })
            }
        }
    }

    fn literal(&mut self) -> Vec<u8> {
        self.at += 1;
        let mut out = Vec::new();
        let mut open = 0usize;
        while let Some(&b) = self.data.get(self.at) {
            self.at += 1;
            match b {
                b'\\' => {
                    let Some(&e) = self.data.get(self.at) else { break };
                    self.at += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'\r' => {
                            if self.data.get(self.at) == Some(&b'\n') {
                                self.at += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut value = u32::from(e - b'0');
                            for _ in 0..2 {
                                match self.data.get(self.at) {
                                    Some(&d @ b'0'..=b'7') => {
                                        value = value * 8 + u32::from(d - b'0');
                                        self.at += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push((value & 0xff) as u8);
                        }
                        other => out.push(other),
                    }
                }
                b'(' => {
                    open += 1;
                    out.push(b);
                }
                b')' => {
                    if open == 0 {
                        break;
                    }
                    open -= 1;
                    out.push(b);
                }
                other => out.push(other),
            }
        }
        out
    }

    /// 값 하나를 만들지 않고 지나간다 — 끝나지 않았거나 너무 깊으면 `None`.
    /// 사전이면 바로 아래의 `/Type` 과 `/Length` 를 함께 알려 준다.
    fn skim(&mut self) -> Option<Skim<'a>> {
        let mut out = Skim { dict: false, kind: None, length: None };
        let mut depth = 0usize;
        // 바깥 사전에서 값을 기다리는 키.
        let mut key: Option<&[u8]> = None;
        loop {
            if !self.charge() {
                return None;
            }
            self.skip_space();
            let b = *self.data.get(self.at)?;
            let top = depth == 1 && out.dict;
            match b {
                b'<' if self.data.get(self.at + 1) == Some(&b'<') => {
                    self.at += 2;
                    out.dict |= depth == 0;
                    key = None;
                    depth += 1;
                }
                b'>' if self.data.get(self.at + 1) == Some(&b'>') => {
                    self.at += 2;
                    depth = depth.saturating_sub(1);
                }
                b'[' => {
                    self.at += 1;
                    key = None;
                    depth += 1;
                }
                b']' => {
                    self.at += 1;
                    depth = depth.saturating_sub(1);
                }
                b'(' => {
                    self.skim_literal()?;
                    key = None;
                }
                b'<' => {
                    let close = find(self.data, self.at, b">")?;
                    self.at = close + 1;
                    key = None;
                }
                b'/' => {
                    self.at += 1;
                    let name = self.word();
                    if top {
                        match key.take() {
                            None => key = Some(name),
                            Some(b"Type") => out.kind = Some(name),
                            Some(_) => {}
                        }
                    }
                }
                b')' | b'{' | b'}' | b'>' => self.at += 1,
                _ => {
                    let word = self.word();
                    if top && key.take() == Some(b"Length".as_slice()) {
                        // `12 0 R` 이면 다른 객체에 있다 — 여기서는 모른다.
                        let save = self.at;
                        self.skip_space();
                        let generation = self.word();
                        self.skip_space();
                        let indirect = !generation.is_empty() && self.word() == b"R";
                        self.at = save;
                        if !indirect {
                            out.length = std::str::from_utf8(word).ok().and_then(|w| w.parse().ok());
                        }
                    }
                }
            }
            if depth == 0 {
                return Some(out);
            }
            if depth > MAX_DEPTH {
                return None;
            }
        }
    }

    fn skim_literal(&mut self) -> Option<()> {
        let mut open = 0usize;
        while let Some(&b) = self.data.get(self.at) {
            self.at += 1;
            match b {
                b'\\' => self.at += 1,
                b'(' => open += 1,
                b')' => {
                    open -= 1;
                    if open == 0 {
                        return Some(());
                    }
                }
                _ => {}
            }
        }
        None
    }
}

/// [`Lexer::skim`] 이 지나가며 본 것.
struct Skim<'a> {
    dict: bool,
    kind: Option<&'a [u8]>,
    length: Option<f64>,
}

/// `<…>` 의 16진 글 — `at` 은 `<` 를 가리키고, 끝난 자리로 옮긴다.
fn hex(data: &[u8], at: &mut usize) -> Vec<u8> {
    *at += 1;
    let mut digits = Vec::new();
    while let Some(&b) = data.get(*at) {
        *at += 1;
        if b == b'>' {
            break;
        }
        if let Some(d) = (b as char).to_digit(16) {
            digits.push(d as u8);
        }
    }
    digits.chunks(2).map(|c| c[0] * 16 + c.get(1).copied().unwrap_or(0)).collect()
}

fn decode_name(raw: &[u8]) -> String {
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let pair = (raw[i] == b'#' && i + 2 < raw.len())
            .then(|| Some((raw[i + 1] as char).to_digit(16)? * 16 + (raw[i + 2] as char).to_digit(16)?))
            .flatten();
        match pair {
            Some(value) => {
                out.push(value as u8);
                i += 3;
            }
            None => {
                out.push(raw[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn find(data: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    data.get(from..)?.windows(needle.len()).position(|w| w == needle).map(|p| from + p)
}

// ---------------------------------------------------------------- 필터

fn inflate(data: &[u8]) -> (Vec<u8>, bool) {
    use std::io::Read;
    let read = |mut reader: Box<dyn Read + '_>| {
        let mut out = Vec::new();
        let ok = reader.by_ref().take(MAX_STREAM as u64 + 1).read_to_end(&mut out).is_ok();
        let complete = ok && out.len() <= MAX_STREAM;
        out.truncate(MAX_STREAM);
        (out, complete)
    };
    let (out, complete) = read(Box::new(flate2::read::ZlibDecoder::new(data)));
    if complete || !out.is_empty() || data.len() < 2 {
        return (out, complete);
    }
    // 머리 두 바이트 없이 저장한 파일이 있다.
    read(Box::new(flate2::read::DeflateDecoder::new(data)))
}

/// Adobe ASCII85 — `z` 는 0 네 바이트, `~` 는 끝. 마지막 불완전한 묶음은 `u` 로 채운다.
fn decode_ascii85(data: &[u8]) -> Option<Vec<u8>> {
    let data = data.strip_prefix(b"<~").unwrap_or(data);
    let mut out = Vec::new();
    let mut group = [0u8; 5];
    let mut len = 0usize;
    let value = |group: &[u8; 5]| group.iter().fold(0u32, |acc, &g| acc.wrapping_mul(85).wrapping_add(u32::from(g)));
    for &b in data {
        if b == b'~' {
            break;
        }
        if is_space(b) {
            continue;
        }
        if b == b'z' && len == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        if !(b'!'..=b'u').contains(&b) || out.len() > MAX_STREAM {
            return None;
        }
        group[len] = b - b'!';
        len += 1;
        if len == 5 {
            out.extend_from_slice(&value(&group).to_be_bytes());
            len = 0;
        }
    }
    if len > 0 {
        group[len..].fill(84);
        out.extend_from_slice(&value(&group).to_be_bytes()[..len - 1]);
    }
    Some(out)
}

fn decode_lzw(data: &[u8], early: usize) -> (Vec<u8>, bool) {
    let mut out = Vec::new();
    let mut table: Vec<(usize, u8)> = Vec::new(); // (앞 코드, 마지막 바이트) — 258 번부터
    let (mut bits, mut count, mut width) = (0u32, 0u32, 9u32);
    let mut previous: Option<usize> = None;
    let mut entry = Vec::new();
    for &byte in data {
        bits = (bits << 8) | u32::from(byte);
        count += 8;
        while count >= width {
            let code = ((bits >> (count - width)) & ((1 << width) - 1)) as usize;
            count -= width;
            if code == 256 {
                table.clear();
                width = 9;
                previous = None;
                continue;
            }
            if code == 257 {
                return (out, true);
            }
            let known = 258 + table.len();
            if code > known || (code == known && previous.is_none()) {
                return (out, false);
            }
            entry.clear();
            let mut walk = if code == known { previous.unwrap_or(0) } else { code };
            while walk >= 258 {
                let (parent, last) = table[walk - 258];
                entry.push(last);
                walk = parent;
            }
            entry.push(walk as u8);
            entry.reverse();
            if code == known {
                entry.push(entry[0]);
            }
            out.extend_from_slice(&entry);
            if let Some(prev) = previous {
                if table.len() < 4096 {
                    table.push((prev, entry[0]));
                }
            }
            previous = Some(code);
            if 258 + table.len() + early >= (1 << width) && width < 12 {
                width += 1;
            }
            if out.len() > MAX_STREAM {
                return (out, false);
            }
        }
    }
    (out, true)
}

fn unpredict(data: Vec<u8>, parms: &Dict) -> Vec<u8> {
    let get = |key: &str, default: usize| parms.get(key).and_then(Obj::num).map(|n| n.max(0.0) as usize).unwrap_or(default);
    let predictor = get("Predictor", 1);
    if predictor <= 1 {
        return data;
    }
    let (colors, depth, columns) = (get("Colors", 1).clamp(1, 32), get("BitsPerComponent", 8).clamp(1, 16), get("Columns", 1).clamp(1, 1 << 20));
    let row = (colors * depth * columns + 7) / 8;
    let pixel = ((colors * depth) / 8).max(1);
    if predictor == 2 {
        let mut out = data;
        if depth == 8 {
            for line in out.chunks_mut(row) {
                for i in colors..line.len() {
                    line[i] = line[i].wrapping_add(line[i - colors]);
                }
            }
        }
        return out;
    }
    let mut out = Vec::with_capacity(data.len());
    let mut previous = vec![0u8; row];
    for chunk in data.chunks(row + 1) {
        if chunk.len() < 2 {
            break;
        }
        let kind = chunk[0];
        let mut line = chunk[1..].to_vec();
        for i in 0..line.len() {
            let left = if i >= pixel { line[i - pixel] } else { 0 };
            let up = previous[i];
            let corner = if i >= pixel { previous[i - pixel] } else { 0 };
            let add = match kind {
                1 => left,
                2 => up,
                3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
                4 => {
                    let p = i16::from(left) + i16::from(up) - i16::from(corner);
                    let (a, b, c) = ((p - i16::from(left)).abs(), (p - i16::from(up)).abs(), (p - i16::from(corner)).abs());
                    if a <= b && a <= c {
                        left
                    } else if b <= c {
                        up
                    } else {
                        corner
                    }
                }
                _ => 0,
            };
            line[i] = line[i].wrapping_add(add);
        }
        out.extend_from_slice(&line);
        previous[..line.len()].copy_from_slice(&line);
    }
    out
}

// ---------------------------------------------------------------- 문서

/// 읽을 수 없는 문서.
#[derive(Debug, PartialEq, Eq)]
pub enum PdfError {
    /// 암호 또는 권한 제한으로 잠겨 있다.
    Encrypted,
    /// 끝까지 훑지 못했다 — 뒤에 덧붙인 판이 있는지 알 수 없다.
    TooComplex(Cut),
}

/// 쪽 하나에서 읽은 것.
#[derive(Default)]
pub struct PageText {
    pub lines: Vec<String>,
    /// 옮기지 못해 `�` 로 둔 글자 수.
    pub unreadable: usize,
    /// 내용 일부를 풀거나 찾지 못했다.
    pub incomplete: bool,
    /// 그림 수 — 글이 없고 그림만 있으면 스캔한 쪽이다.
    pub images: usize,
    /// 글꼴 정보를 찾지 못해 글자를 짐작했다.
    pub guessed: bool,
    /// 몫이 다해 이 쪽은 읽지 못했다 — 글은 비어 있다.
    pub cut: Option<Cut>,
}

struct Page {
    dict: Rc<Dict>,
    resources: Rc<Dict>,
}

/// 글꼴 캐시의 열쇠 — 참조면 번호, 그 자리에 쓴 사전이면 문서 안 주소.
#[derive(PartialEq, Eq, Hash)]
enum FontKey {
    Object(u32),
    Inline(*const Obj),
}

/// 훑을 때 알아 둔 객체의 종류.
#[derive(Clone, Copy, PartialEq)]
enum Hint {
    /// 묶음 안의 객체 — 열어 보기 전에는 모른다.
    Unknown,
    Stream,
    Catalog,
    Pages,
    Page,
    Other,
}

#[derive(Clone, Copy)]
enum At {
    /// 파일에서 `obj` 뒤의 값이 시작하는 곳.
    File(usize),
    /// `packs[n]` 안의 자리.
    Packed(usize, usize),
}

struct Slot {
    /// 파일 안 위치(묶음 안 객체는 묶음의 위치) — 뒤의 것이 이긴다.
    position: usize,
    at: At,
    hint: Hint,
    value: OnceCell<Box<Obj>>,
}

pub struct Document<'a> {
    data: &'a [u8],
    /// 번호 → 객체가 있는 곳.
    objects: HashMap<u32, Slot>,
    /// 풀어 둔 객체 스트림.
    packs: Vec<Vec<u8>>,
    pages: Vec<Page>,
    /// 쪽 나무를 끝까지 따라가지 못했다.
    pages_missing: bool,
    catalog: Dict,
    decoded: Cell<usize>,
    fonts: RefCell<HashMap<FontKey, Rc<Font>>>,
    budget: Budget,
}

impl<'a> Document<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, PdfError> {
        let mut doc = Document {
            data,
            objects: HashMap::new(),
            packs: Vec::new(),
            pages: Vec::new(),
            pages_missing: false,
            catalog: Dict::new(),
            decoded: Cell::new(0),
            fonts: RefCell::new(HashMap::new()),
            budget: Budget::new(),
        };
        let (mut trailers, special) = doc.scan();
        for id in &special {
            let Some(position) = doc.objects.get(id).map(|slot| slot.position) else { continue };
            if let Some(Obj::Stream(dict, _, _)) = doc.object(*id) {
                if dict.get("Type").and_then(Obj::name) == Some("XRef") {
                    trailers.push((position, dict.clone()));
                }
            }
        }
        trailers.sort_by_key(|(position, _)| *position);
        if trailers.iter().any(|(_, t)| t.get("Encrypt").is_some_and(|e| !matches!(e, Obj::Null))) {
            return Err(PdfError::Encrypted);
        }
        doc.expand_object_streams(&special);
        // 끝까지 훑지 못했으면 앞의 판을 지금 글처럼 보이게 된다.
        if let Some(why) = doc.budget.spent.get() {
            return Err(PdfError::TooComplex(why));
        }
        let root = trailers.iter().rev().find_map(|(_, t)| t.get("Root"));
        doc.catalog = root
            .and_then(|r| doc.resolve(r).dict().cloned())
            .filter(|c| c.contains_key("Pages"))
            .or_else(|| {
                let ids = doc.sorted_ids();
                ids.iter().rev().find_map(|id| doc.of_type(*id, Hint::Catalog, "Catalog")).cloned()
            })
            .unwrap_or_default();
        doc.collect_pages();
        Ok(doc)
    }

    /// 파일이 너무 크거나 복잡해 일부를 읽지 않았다.
    pub fn cut_short(&self) -> bool {
        self.budget.short.get()
    }

    /// 쪽 수가 원본보다 적을 수 있다.
    pub fn pages_missing(&self) -> bool {
        self.pages_missing
    }

    /// 객체의 자리를 앞에서부터 찾는다 — 값은 만들지 않는다. 뒤에 다시 정의한 것이 이긴다.
    /// 돌려주는 것은 `trailer` 사전들과, 바로 열어야 하는 `XRef` · `ObjStm` 의 번호.
    fn scan(&mut self) -> (Vec<(usize, Dict)>, Vec<u32>) {
        let header = regex::bytes::Regex::new(r"(?-u)(\d{1,10})[\x00\t\n\x0c\r ]+\d{1,5}[\x00\t\n\x0c\r ]+obj").expect("고정 정규식");
        let data = self.data;
        let mut at = 0usize;
        let mut special = Vec::new();
        while let Some(found) = header.captures_at(data, at) {
            let whole = found.get(0).expect("전체 일치");
            at = whole.end();
            let Some(id) = std::str::from_utf8(&found[1]).ok().and_then(|v| v.parse::<u32>().ok()) else {
                continue;
            };
            if !self.budget.work(whole.end() - whole.start()) {
                break;
            }
            let mut lexer = Lexer::new(data, whole.end(), &self.budget);
            lexer.skip_space();
            let value = lexer.at;
            let skim = lexer.skim();
            // 끝나지 않은 객체를 끝까지 읽은 것도 일이다.
            lexer.charge();
            let Some(skim) = skim else {
                if self.budget.spent.get().is_some() {
                    break;
                }
                continue;
            };
            let mut end = lexer.at;
            let mut hint = match skim.kind {
                Some(b"Catalog") => Hint::Catalog,
                Some(b"Pages") => Hint::Pages,
                Some(b"Page") => Hint::Page,
                _ => Hint::Other,
            };
            if let Some((_, stream_end)) = skim.dict.then(|| self.stream_at(end, skim.length)).flatten() {
                (end, hint) = (stream_end, Hint::Stream);
                if matches!(skim.kind, Some(b"XRef" | b"ObjStm")) {
                    special.push(id);
                }
            }
            at = at.max(end);
            if !self.define(id, whole.start(), At::File(value), hint) {
                break;
            }
        }
        special.sort_unstable();
        special.dedup();
        let mut trailers = Vec::new();
        let mut at = 0usize;
        while let Some(found) = find(data, at, b"trailer") {
            at = found + b"trailer".len();
            let mut lexer = Lexer::new(data, at, &self.budget);
            let parsed = lexer.next(0);
            if let Some(Obj::Dict(dict)) = parsed {
                if dict.contains_key("Root") || dict.contains_key("Size") {
                    self.budget.take(&self.budget.values, lexer.values);
                    self.budget.take(&self.budget.kept, lexer.bytes);
                    trailers.push((found, dict));
                }
            }
            if self.budget.spent.get().is_some() {
                break;
            }
        }
        (trailers, special)
    }

    /// 객체의 자리를 적는다 — 객체가 너무 많으면 `false`.
    fn define(&mut self, id: u32, position: usize, at: At, hint: Hint) -> bool {
        match self.objects.get(&id) {
            Some(older) if older.position >= position => return true,
            None if self.objects.len() >= MAX_OBJECTS => {
                self.budget.exhaust(Cut::Size);
                return false;
            }
            _ => {}
        }
        self.objects.insert(id, Slot { position, at, hint, value: OnceCell::new() });
        true
    }

    /// `at` 뒤에 `stream` 이 이어지면 그 내용의 범위.
    fn stream_at(&self, at: usize, length: Option<f64>) -> Option<(usize, usize)> {
        let data = self.data;
        let mut lexer = Lexer::new(data, at, &self.budget);
        lexer.skip_space();
        if !data[lexer.at..].starts_with(b"stream") {
            return None;
        }
        let mut start = lexer.at + b"stream".len();
        if data.get(start) == Some(&b'\r') {
            start += 1;
        }
        if data.get(start) == Some(&b'\n') {
            start += 1;
        }
        let end = length.and_then(|n| self.stream_end(start, n)).unwrap_or_else(|| {
            let found = find(data, start, b"endstream").unwrap_or(data.len());
            self.budget.work(found.saturating_sub(start));
            found
        });
        Some((start, end))
    }

    /// 번호의 객체 — 처음이면 해석해 둔다.
    fn object(&self, id: u32) -> Option<&Obj> {
        let slot = self.objects.get(&id)?;
        if slot.value.get().is_none() {
            // `load` 는 다른 객체를 찾지 않으므로 되돌아 들어오지 않는다.
            let value = Box::new(self.load(slot.at));
            let _ = slot.value.set(value);
        }
        slot.value.get().map(|value| &**value)
    }

    fn load(&self, at: At) -> Obj {
        let (data, start) = match at {
            At::File(start) => (self.data, start),
            At::Packed(pack, start) => (self.packs.get(pack).map_or(&[][..], Vec::as_slice), start),
        };
        let mut lexer = Lexer::new(data, start, &self.budget);
        let parsed = lexer.next(0);
        self.budget.take(&self.budget.values, lexer.values);
        self.budget.take(&self.budget.kept, lexer.bytes);
        match parsed {
            Some(Obj::Dict(dict)) if matches!(at, At::File(_)) => {
                match self.stream_at(lexer.at, dict.get("Length").and_then(Obj::num)) {
                    Some((start, end)) => Obj::Stream(dict, start, end),
                    None => Obj::Dict(dict),
                }
            }
            other => other.unwrap_or(Obj::Null),
        }
    }

    /// 선언한 길이가 맞으면(바로 뒤가 `endstream`) 그 끝 — 아니면 `None`.
    fn stream_end(&self, start: usize, length: f64) -> Option<usize> {
        let end = start.checked_add(length.max(0.0) as usize).filter(|end| *end <= self.data.len())?;
        let mut lexer = Lexer::new(self.data, end, &self.budget);
        lexer.skip_space();
        // 긴 빈칸 · 주석을 객체마다 다시 건너뛸 수 있다.
        self.budget.work(lexer.at - end);
        self.data[lexer.at..].starts_with(b"endstream").then_some(end)
    }

    /// 묶어서 압축한 객체(`/ObjStm`)를 풀어 그 안의 자리를 적는다.
    fn expand_object_streams(&mut self, special: &[u32]) {
        let mut packs: Vec<(usize, Dict, usize, usize)> = special
            .iter()
            .filter_map(|id| {
                let position = self.objects.get(id)?.position;
                match self.object(*id)? {
                    Obj::Stream(dict, start, end) if dict.get("Type").and_then(Obj::name) == Some("ObjStm") => {
                        Some((position, dict.clone(), *start, *end))
                    }
                    _ => None,
                }
            })
            .collect();
        packs.sort_by_key(|p| p.0);
        let mut held = 0usize;
        for (position, dict, start, end) in packs {
            if self.budget.spent.get().is_some() {
                break;
            }
            let Some((bytes, _)) = self.decode(&dict, start, end) else { continue };
            held = held.saturating_add(bytes.len());
            if held > MAX_PACK_BYTES {
                self.budget.exhaust(Cut::Size);
                break;
            }
            let number = |key: &str| dict.get(key).and_then(|v| self.resolve(v).num()).unwrap_or(0.0).max(0.0) as usize;
            let (count, first) = (number("N").min(MAX_OBJECTS), number("First"));
            let mut header = Lexer::transient(&bytes, &self.budget);
            let mut entries = Vec::new();
            for _ in 0..count {
                header.values = 0;
                let (Some(Obj::Num(id)), Some(Obj::Num(offset))) = (header.next(0), header.next(0)) else { break };
                entries.push((id as u32, offset.max(0.0) as usize));
            }
            let pack = self.packs.len();
            self.packs.push(bytes);
            for (id, offset) in entries {
                if !self.define(id, position, At::Packed(pack, first.saturating_add(offset)), Hint::Unknown) {
                    break;
                }
            }
        }
    }

    fn resolve<'b>(&'b self, mut object: &'b Obj) -> &'b Obj {
        for _ in 0..16 {
            match object {
                Obj::Ref(id) => match self.object(*id) {
                    Some(next) => object = next,
                    None => return &Obj::Null,
                },
                _ => return object,
            }
        }
        &Obj::Null
    }

    fn get<'b>(&'b self, dict: &'b Dict, key: &str) -> Option<&'b Obj> {
        dict.get(key).map(|v| self.resolve(v)).filter(|v| !matches!(v, Obj::Null))
    }

    fn get_dict<'b>(&'b self, dict: &'b Dict, key: &str) -> Option<&'b Dict> {
        self.get(dict, key).and_then(Obj::dict)
    }

    fn get_num(&self, dict: &Dict, key: &str) -> Option<f64> {
        self.get(dict, key).and_then(Obj::num)
    }

    fn get_name<'b>(&'b self, dict: &'b Dict, key: &str) -> Option<&'b str> {
        self.get(dict, key).and_then(Obj::name)
    }

    /// 필터를 푼 내용과 끝까지 풀렸는지. 모르는 필터면 `None`.
    fn decode(&self, dict: &Dict, start: usize, end: usize) -> Option<(Vec<u8>, bool)> {
        if self.decoded.get() > MAX_DECODED_TOTAL {
            self.budget.exhaust(Cut::Size);
            return None;
        }
        let end = match dict.get("Length") {
            Some(length @ Obj::Ref(_)) => self.resolve(length).num().and_then(|n| self.stream_end(start, n)).unwrap_or(end),
            _ => end,
        };
        let raw = self.data.get(start..end)?;
        if !self.budget.work(raw.len()) {
            return None;
        }
        let mut data = raw.to_vec();
        let mut complete = true;
        let filters: Vec<&Obj> = match self.get(dict, "Filter") {
            Some(Obj::Array(a)) if a.len() <= 8 => a.iter().map(|f| self.resolve(f)).collect(),
            Some(Obj::Array(_)) => return None,
            Some(f) => vec![f],
            None => Vec::new(),
        };
        let parms = dict.get("DecodeParms").or_else(|| dict.get("DP")).map(|p| self.resolve(p));
        for (index, filter) in filters.iter().enumerate() {
            let own = match parms {
                Some(Obj::Array(a)) => a.get(index).map(|p| self.resolve(p)).and_then(Obj::dict),
                Some(other) => other.dict(),
                None => None,
            };
            data = match filter.name()? {
                "FlateDecode" | "Fl" => {
                    let (out, ok) = inflate(&data);
                    complete &= ok;
                    match own {
                        Some(p) => unpredict(out, p),
                        None => out,
                    }
                }
                "LZWDecode" | "LZW" => {
                    let early = own.and_then(|p| p.get("EarlyChange")).and_then(Obj::num).map_or(1, |n| n as usize);
                    let (out, ok) = decode_lzw(&data, early.min(1));
                    complete &= ok;
                    match own {
                        Some(p) => unpredict(out, p),
                        None => out,
                    }
                }
                "ASCII85Decode" | "A85" => decode_ascii85(&data)?,
                "ASCIIHexDecode" | "AHx" => {
                    let mut wrapped = vec![b'<'];
                    wrapped.extend_from_slice(&data);
                    hex(&wrapped, &mut 0)
                }
                "RunLengthDecode" | "RL" => {
                    let mut out = Vec::new();
                    let mut i = 0;
                    while i < data.len() && data[i] != 128 && out.len() <= MAX_STREAM {
                        let n = data[i] as usize;
                        if n < 128 {
                            out.extend_from_slice(data.get(i + 1..(i + 2 + n).min(data.len())).unwrap_or(&[]));
                            i += n + 2;
                        } else {
                            out.extend(std::iter::repeat(data.get(i + 1).copied().unwrap_or(0)).take(257 - n));
                            i += 2;
                        }
                    }
                    out
                }
                _ => return None,
            };
            if !self.budget.work(data.len()) {
                return None;
            }
        }
        self.decoded.set(self.decoded.get().saturating_add(data.len()));
        Some((data, complete))
    }

    fn decode_object(&self, object: &Obj) -> Option<(Vec<u8>, bool)> {
        match self.resolve(object) {
            Obj::Stream(dict, start, end) => self.decode(dict, *start, *end),
            _ => None,
        }
    }

    fn sorted_ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self.objects.keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    /// 번호의 객체가 그 `/Type` 의 사전이면 돌려준다 — 종류를 아는 객체는 열지 않고 거른다.
    fn of_type(&self, id: u32, hint: Hint, kind: &str) -> Option<&Dict> {
        let slot = self.objects.get(&id)?;
        if slot.hint != hint && slot.hint != Hint::Unknown {
            return None;
        }
        self.object(id)?.dict().filter(|d| d.get("Type").and_then(Obj::name) == Some(kind))
    }

    fn collect_pages(&mut self) {
        let root = self.catalog.get("Pages").cloned().or_else(|| {
            self.sorted_ids().into_iter().find_map(|id| {
                let dict = self.of_type(id, Hint::Pages, "Pages")?;
                (!dict.contains_key("Parent")).then_some(Obj::Ref(id))
            })
        });
        // 쪽들이 같은 사전을 함께 쓴다 — 쪽마다 복사하면 큰 `Resources` 하나가 수천 벌이 된다.
        let mut shared: HashMap<*const Dict, Rc<Dict>> = HashMap::new();
        let mut share = |dict: &Dict| shared.entry(dict as *const Dict).or_insert_with(|| Rc::new(dict.clone())).clone();
        let mut pages = Vec::new();
        let mut missing = false;
        if let Some(root) = &root {
            let mut seen = HashSet::new();
            let mut stack: Vec<(&Obj, Rc<Dict>, usize)> = vec![(root, Rc::default(), 0)];
            while let Some((node, inherited, depth)) = stack.pop() {
                if pages.len() >= MAX_PAGES {
                    self.budget.short.set(true);
                    missing = true;
                    break;
                }
                if depth > MAX_DEPTH {
                    continue;
                }
                if let Obj::Ref(id) = node {
                    if !seen.insert(*id) {
                        continue;
                    }
                }
                let Some(dict) = self.resolve(node).dict() else { continue };
                let resources = self.get_dict(dict, "Resources").map(&mut share).unwrap_or(inherited);
                match self.get(dict, "Kids").and_then(Obj::array) {
                    Some(kids) => {
                        if !self.budget.work(kids.len()) || stack.len().saturating_add(kids.len()) > 4 * MAX_PAGES {
                            self.budget.short.set(true);
                            missing = true;
                            break;
                        }
                        stack.extend(kids.iter().rev().map(|kid| (kid, resources.clone(), depth + 1)));
                    }
                    None if dict.get("Type").and_then(Obj::name) != Some("Pages") => {
                        pages.push(Page { dict: share(dict), resources });
                    }
                    None => {}
                }
            }
        }
        if pages.is_empty() {
            pages = self
                .sorted_ids()
                .into_iter()
                .filter_map(|id| self.of_type(id, Hint::Page, "Page"))
                .take(MAX_PAGES)
                .map(|dict| Page { resources: self.get_dict(dict, "Resources").map(&mut share).unwrap_or_default(), dict: share(dict) })
                .collect();
        }
        self.pages_missing = missing || self.budget.spent.get().is_some();
        self.pages = pages;
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// 동적 양식(XFA)은 값이 쪽 내용에 없다.
    pub fn has_xfa(&self) -> bool {
        self.get_dict(&self.catalog, "AcroForm").is_some_and(|form| form.contains_key("XFA"))
    }

    pub fn page_text(&self, index: usize) -> PageText {
        let cut = |why| PageText { cut: Some(why), ..PageText::default() };
        if let Some(why) = self.budget.spent.get() {
            return cut(why);
        }
        let mut machine = Machine::new(self);
        let Some(page) = self.pages.get(index) else { return machine.finish(Vec::new()) };
        let mut content = Vec::new();
        let parts: Vec<&Obj> = match page.dict.get("Contents").map(|c| (c, self.resolve(c))) {
            Some((_, Obj::Array(a))) => a.iter().collect(),
            Some((original, _)) => vec![original],
            None => Vec::new(),
        };
        for part in parts {
            match self.decode_object(part) {
                Some((bytes, complete)) => {
                    // 같은 큰 스트림을 여러 번 가리킬 수 있다 — 한 쪽의 상한에서 멈춘다.
                    if content.len().saturating_add(bytes.len()) >= MAX_PAGE_BYTES {
                        machine.out.incomplete = true;
                        break;
                    }
                    machine.out.incomplete |= !complete;
                    content.extend_from_slice(&bytes);
                    content.push(b'\n');
                }
                None => machine.out.incomplete = true,
            }
        }
        machine.run(&content, &page.resources, State::default(), 0);
        let notes = machine.annotations(&page.dict);
        let truncated = machine.truncated;
        let text = machine.finish(notes);
        // 몫이 다한 뒤의 글은 글꼴이나 내용이 빠져 다르게 읽힐 수 있다 — 내지 않는다.
        match self.budget.spent.get().or(truncated.then_some(Cut::Size)) {
            Some(why) => cut(why),
            None => text,
        }
    }

    /// 쪽에서 글이 하나도 안 나올 때 — 글이 든 내용 객체를 번호 순으로 모두 읽는다.
    pub fn loose_text(&self) -> PageText {
        let mut machine = Machine::new(self);
        for id in self.sorted_ids() {
            if self.budget.spent.get().is_some() {
                break;
            }
            if !self.objects.get(&id).is_some_and(|slot| slot.hint == Hint::Stream) {
                continue;
            }
            // 그림은 풀지 않는다 — 스캔 문서에서 몫만 다 쓰고 "다 읽지 못했다" 고 알리게 된다.
            let image = self.object(id).and_then(Obj::dict).and_then(|d| d.get("Subtype")).and_then(Obj::name) == Some("Image");
            if image {
                continue;
            }
            let Some((bytes, _)) = self.decode_object(&Obj::Ref(id)) else { continue };
            if find(&bytes, 0, b"BT").is_none() || find(&bytes, 0, b"begincmap").is_some() {
                continue;
            }
            machine.run(&bytes, &Dict::new(), State::default(), MAX_FORM_DEPTH);
        }
        machine.finish(Vec::new())
    }

    fn font(&self, resources: &Dict, name: &str) -> Option<Rc<Font>> {
        let entry = self.get_dict(resources, "Font")?.get(name)?;
        let key = match entry {
            Obj::Ref(id) => FontKey::Object(*id),
            // 그 자리에 쓴 사전도 한 번만 해석한다 — `Tf` 마다 다시 하면 쪽 하나가 수십 초 걸린다.
            _ => FontKey::Inline(entry as *const Obj),
        };
        if let Some(font) = self.fonts.borrow().get(&key).cloned() {
            return Some(font);
        }
        let font = Rc::new(Font::load(self, self.resolve(entry).dict()?));
        self.fonts.borrow_mut().insert(key, font.clone());
        Some(font)
    }
}

// ---------------------------------------------------------------- 글꼴

struct Font {
    /// 여러 바이트 코드(Type0).
    composite: bool,
    codes: CodeSize,
    to_unicode: HashMap<u32, String>,
    /// 한 바이트 글꼴의 코드 → 글.
    table: HashMap<u8, String>,
    widths: HashMap<u32, f64>,
    default_width: f64,
    /// 폭 표가 없는 표준 글꼴 — Helvetica 의 ASCII 폭을 쓴다.
    helvetica: bool,
    /// 코드 배정을 알 수 없는 Type1 글꼴 — 표에 없는 ASCII 코드는 그 글자로 보고 짐작했다고 알린다.
    ascii_guess: bool,
    /// 글자표가 상한을 넘어 다 펼치지 못했다.
    truncated: bool,
}

#[derive(PartialEq, Clone, Copy)]
enum CodeSize {
    One,
    Two,
    /// 코드가 곧 UTF-16 (`Uni…-UCS2-H`).
    Utf16,
    /// 옛 동아시아 CMap — ASCII 는 한 바이트, 나머지는 두 바이트.
    Legacy,
}

impl Font {
    fn load(doc: &Document, dict: &Dict) -> Font {
        let mut font = Font {
            composite: false,
            codes: CodeSize::One,
            to_unicode: HashMap::new(),
            table: HashMap::new(),
            widths: HashMap::new(),
            default_width: 500.0,
            helvetica: false,
            ascii_guess: false,
            truncated: false,
        };
        // 글꼴 하나의 표(256 칸)가 차지하는 몫.
        if !doc.budget.take(&doc.budget.kept, 8 * 1024) {
            return font;
        }
        if let Some((cmap, _)) = dict.get("ToUnicode").and_then(|o| doc.decode_object(o)) {
            (font.to_unicode, font.truncated) = parse_to_unicode(&cmap, &doc.budget);
        }
        if doc.get_name(dict, "Subtype") == Some("Type0") {
            font.composite = true;
            font.codes = match doc.get(dict, "Encoding") {
                Some(Obj::Name(n)) if n.starts_with("Identity") => CodeSize::Two,
                Some(Obj::Name(n)) if n.starts_with("Uni") && (n.contains("UCS2") || n.contains("UTF16")) => CodeSize::Utf16,
                Some(Obj::Name(_)) => CodeSize::Legacy,
                _ => CodeSize::Two,
            };
            font.default_width = 1000.0;
            let descendant = doc
                .get(dict, "DescendantFonts")
                .and_then(Obj::array)
                .and_then(|a| a.first())
                .and_then(|d| doc.resolve(d).dict());
            if let Some(descendant) = descendant {
                font.default_width = doc.get_num(descendant, "DW").unwrap_or(1000.0);
                if font.codes == CodeSize::Two {
                    let items = doc.get(descendant, "W").and_then(Obj::array).unwrap_or(&[]);
                    let mut i = 0;
                    let mut steps = 0usize;
                    let mut set = |code: u32, width: f64| {
                        steps += 1;
                        let more = steps <= MAX_WIDTH_STEPS && doc.budget.work(1);
                        if more && font.widths.insert(code, width).is_none() {
                            return doc.budget.take(&doc.budget.kept, 16);
                        }
                        more
                    };
                    'widths: while i + 1 < items.len() {
                        let Some(first) = doc.resolve(&items[i]).num() else { break };
                        let first = first as u32;
                        match doc.resolve(&items[i + 1]) {
                            Obj::Array(list) => {
                                for (step, w) in list.iter().enumerate().take(65_536) {
                                    if let Some(w) = doc.resolve(w).num() {
                                        if !set(first.saturating_add(step as u32), w) {
                                            break 'widths;
                                        }
                                    }
                                }
                                i += 2;
                            }
                            last => {
                                let (Some(last), Some(w)) = (last.num(), items.get(i + 2).and_then(|w| doc.resolve(w).num())) else {
                                    break;
                                };
                                for code in first..=(last as u32).min(first.saturating_add(65_535)) {
                                    if !set(code, w) {
                                        break 'widths;
                                    }
                                }
                                i += 3;
                            }
                        }
                    }
                }
            }
            return font;
        }

        let subtype = doc.get_name(dict, "Subtype").unwrap_or("");
        let base = doc.get_name(dict, "BaseFont").unwrap_or("");
        let descriptor = doc.get_dict(dict, "FontDescriptor");
        let flags = descriptor.and_then(|d| doc.get_num(d, "Flags")).unwrap_or(0.0) as i64;
        let symbolic = flags & 4 != 0 && flags & 32 == 0;
        // `ABCDEF+이름` — 쓴 글자만 담은 글꼴. 코드 배정이 제멋대로일 수 있다.
        let subset = base.len() > 7 && base.as_bytes()[6] == b'+';
        let dingbats = base.ends_with("Symbol") || base.ends_with("ZapfDingbats") || base.contains("Wingdings");
        let implicit = (!symbolic && !subset && !dingbats && subtype != "Type3").then_some(BaseEncoding::Standard);
        let (named, differences): (_, &[Obj]) = match doc.get(dict, "Encoding") {
            Some(Obj::Name(n)) => (BaseEncoding::named(n), &[]),
            Some(Obj::Dict(d)) => (
                doc.get_name(d, "BaseEncoding").and_then(BaseEncoding::named).or(implicit),
                doc.get(d, "Differences").and_then(Obj::array).unwrap_or(&[]),
            ),
            _ => (implicit, &[]),
        };
        if let Some(encoding) = named {
            font.use_encoding(encoding);
        } else if let Some(built_in) = descriptor.and_then(|d| built_in_encoding(doc, d)) {
            // 인코딩을 적지 않은 글꼴은 글꼴 파일 안의 배정을 따른다(pdfTeX 가 만드는 모양).
            match built_in {
                BuiltIn::Standard => font.use_encoding(BaseEncoding::Standard),
                BuiltIn::Names(names) => {
                    for (code, name) in names {
                        font.table.insert(code, glyph_text(&name).unwrap_or_default());
                    }
                }
            }
        } else {
            // CFF · TrueType 으로 심은 글꼴은 제 배정이 따로 있다(읽지 않는다) — 짐작하면 다른 숫자가 된다.
            let own = descriptor.is_some_and(|d| d.contains_key("FontFile2") || d.contains_key("FontFile3"));
            font.ascii_guess = matches!(subtype, "Type1" | "MMType1") && !dingbats && !own && font.to_unicode.is_empty();
        }
        let mut code = 0u32;
        for item in differences.iter().take(1_024) {
            match doc.resolve(item) {
                Obj::Num(n) => code = n.max(0.0) as u32,
                Obj::Name(name) => {
                    if let Ok(byte) = u8::try_from(code) {
                        // 뜻을 모르는 이름은 빈 글 — 다른 글자로 짐작하지 않는다.
                        font.table.insert(byte, glyph_text(name).unwrap_or_default());
                    }
                    code = code.saturating_add(1);
                }
                _ => {}
            }
        }
        let first = doc.get_num(dict, "FirstChar").unwrap_or(0.0).max(0.0) as u32;
        // Type3 의 폭은 글리프 좌표다 — 1000 단위로 옮긴다.
        let scale = match (subtype, doc.get(dict, "FontMatrix").and_then(Obj::array)) {
            ("Type3", Some(m)) => m.first().and_then(Obj::num).unwrap_or(0.001) * 1000.0,
            _ => 1.0,
        };
        for (step, w) in doc.get(dict, "Widths").and_then(Obj::array).unwrap_or(&[]).iter().enumerate().take(256) {
            if let Some(w) = doc.resolve(w).num() {
                font.widths.insert(first.saturating_add(step as u32), w * scale);
            }
        }
        font.default_width = descriptor.and_then(|d| doc.get_num(d, "MissingWidth")).filter(|w| *w > 0.0).unwrap_or(500.0);
        if font.widths.is_empty() {
            font.helvetica = !base.contains("Courier");
            if base.contains("Courier") {
                font.default_width = 600.0;
            }
        }
        font
    }

    fn use_encoding(&mut self, encoding: BaseEncoding) {
        for code in 0..=255u8 {
            if let Some(text) = encoding.text(code) {
                self.table.insert(code, text);
            }
        }
    }

    /// 표에도 ToUnicode 에도 없어 ASCII 로 짐작하는 코드인가.
    fn guesses(&self, code: u32) -> bool {
        self.ascii_guess && (0x21..0x7f).contains(&code) && !self.table.contains_key(&(code as u8))
    }

    /// 문자열 → 코드 목록.
    fn split(&self, bytes: &[u8]) -> Vec<u32> {
        match self.codes {
            CodeSize::One => bytes.iter().map(|b| u32::from(*b)).collect(),
            CodeSize::Two => bytes.chunks(2).map(|c| c.iter().fold(0u32, |a, b| a * 256 + u32::from(*b))).collect(),
            CodeSize::Utf16 => {
                let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
                char::decode_utf16(units).map(|c| c.map_or(u32::MAX, u32::from)).collect()
            }
            CodeSize::Legacy => {
                let mut out = Vec::new();
                let mut i = 0;
                while i < bytes.len() {
                    if bytes[i] < 0x81 || i + 1 >= bytes.len() {
                        out.push(u32::from(bytes[i]));
                        i += 1;
                    } else {
                        out.push(u32::from(bytes[i]) * 256 + u32::from(bytes[i + 1]));
                        i += 2;
                    }
                }
                out
            }
        }
    }

    fn text(&self, code: u32) -> Option<String> {
        if let Some(mapped) = self.to_unicode.get(&code) {
            return clean(mapped);
        }
        match self.codes {
            CodeSize::Utf16 => char::from_u32(code).and_then(|c| clean(&c.to_string())),
            CodeSize::Legacy => (0x20..0x7f).contains(&code).then(|| (code as u8 as char).to_string()),
            _ if self.composite => None,
            _ => u8::try_from(code).ok().and_then(|b| match self.table.get(&b) {
                Some(text) => clean(text).or_else(|| (b == 32).then(|| " ".to_string())),
                None if self.guesses(code) => Some((b as char).to_string()),
                None => (b == 32).then(|| " ".to_string()),
            }),
        }
    }

    fn width(&self, code: u32) -> f64 {
        if let Some(w) = self.widths.get(&code) {
            return *w;
        }
        if self.helvetica {
            let index = (code as usize).wrapping_sub(32);
            return crate::cowork::HELVETICA_WIDTHS.get(index).map_or(556.0, |w| f64::from(*w));
        }
        match self.codes {
            CodeSize::Utf16 | CodeSize::Legacy if code < 0x80 => 500.0,
            _ => self.default_width,
        }
    }
}

enum BuiltIn {
    Standard,
    Names(Vec<(u8, String)>),
}

/// Type1 글꼴 파일(`FontFile`)의 평문 부분에 적힌 코드 배정 — `dup 65 /A put`.
fn built_in_encoding(doc: &Document, descriptor: &Dict) -> Option<BuiltIn> {
    let (program, _) = descriptor.get("FontFile").and_then(|f| doc.decode_object(f))?;
    let clear = &program[..find(&program, 0, b"eexec").unwrap_or(program.len()).min(64 * 1024)];
    let from = find(clear, 0, b"/Encoding")? + b"/Encoding".len();
    let mut lexer = Lexer::transient(&clear[from..], &doc.budget);
    let mut last: [Option<Obj>; 3] = [None, None, None];
    let mut names = Vec::new();
    while let Some(object) = lexer.next(0) {
        match &object {
            Obj::Op(op) if op == "StandardEncoding" && names.is_empty() => return Some(BuiltIn::Standard),
            Obj::Op(op) if op == "readonly" || op == "def" => {
                if !names.is_empty() {
                    break;
                }
            }
            Obj::Op(op) if op == "put" => {
                if let [Some(Obj::Op(dup)), Some(Obj::Num(code)), Some(Obj::Name(name))] = &last {
                    if dup == "dup" && (0.0..256.0).contains(code) && names.len() < 1_024 {
                        names.push((*code as u8, name.clone()));
                    }
                }
            }
            _ => {}
        }
        last.rotate_left(1);
        last[2] = Some(object);
        lexer.values = 0;
        lexer.bytes = 0;
    }
    (!names.is_empty()).then_some(BuiltIn::Names(names))
}

/// 보이는 글자만 — 제어 문자·사용자 영역·대체 문자는 옮기지 못한 것이다.
fn clean(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\t' | '\r' | '\n' => out.push(' '),
            // 기호 글꼴의 글머리 기호.
            '\u{f0b7}' | '\u{f0a7}' | '\u{f0d8}' | '\u{f076}' | '\u{f06e}' | '\u{f06c}' => out.push('•'),
            '\u{fb00}' => out.push_str("ff"),
            '\u{fb01}' => out.push_str("fi"),
            '\u{fb02}' => out.push_str("fl"),
            '\u{fb03}' => out.push_str("ffi"),
            '\u{fb04}' => out.push_str("ffl"),
            c if c.is_control() || c == UNREADABLE || ('\u{e000}'..='\u{f8ff}').contains(&c) => return None,
            c => out.push(c),
        }
    }
    (!out.is_empty()).then_some(out)
}

#[derive(Clone, Copy)]
enum BaseEncoding {
    Standard,
    WinAnsi,
    MacRoman,
}

const WIN_ANSI_HIGH: &str = "€\0‚ƒ„…†‡ˆ‰Š‹Œ\0Ž\0\0‘’“”•–—˜™š›œ\0žŸ";
const MAC_ROMAN_HIGH: &str = "ÄÅÇÉÑÖÜáàâäãåçéèêëíìîïñóòôöõúùûü†°¢£§•¶ß®©™´¨≠ÆØ∞±≤≥¥µ∂∑∏π∫ªºΩæø¿¡¬√ƒ≈∆«»… ÀÃÕŒœ–—“”‘’÷◊ÿŸ⁄€‹›ﬁﬂ‡·‚„‰ÂÊÁËÈÍÎÏÌÓÔ\0ÒÚÛÙıˆ˜¯˘˙˚¸˝˛ˇ";

impl BaseEncoding {
    fn named(name: &str) -> Option<Self> {
        match name {
            "StandardEncoding" | "PDFDocEncoding" => Some(Self::Standard),
            "WinAnsiEncoding" => Some(Self::WinAnsi),
            "MacRomanEncoding" => Some(Self::MacRoman),
            _ => None,
        }
    }

    fn text(self, code: u8) -> Option<String> {
        if (0x20..0x7f).contains(&code) {
            return Some((code as char).to_string());
        }
        let c = match self {
            Self::WinAnsi if code >= 0xa0 => Some(code as char),
            Self::WinAnsi => (code >= 0x80).then(|| WIN_ANSI_HIGH.chars().nth(usize::from(code - 0x80))).flatten(),
            Self::MacRoman => (code >= 0x80).then(|| MAC_ROMAN_HIGH.chars().nth(usize::from(code - 0x80))).flatten(),
            Self::Standard => STANDARD_HIGH.iter().find(|(c, _)| *c == code).map(|(_, ch)| *ch),
        };
        c.filter(|c| *c != '\0').map(|c| c.to_string())
    }
}

#[rustfmt::skip]
const STANDARD_HIGH: &[(u8, char)] = &[
    (0xa1, '¡'), (0xa2, '¢'), (0xa3, '£'), (0xa4, '⁄'), (0xa5, '¥'), (0xa6, 'ƒ'), (0xa7, '§'), (0xa8, '¤'), (0xa9, '\''),
    (0xaa, '“'), (0xab, '«'), (0xac, '‹'), (0xad, '›'), (0xae, 'ﬁ'), (0xaf, 'ﬂ'), (0xb1, '–'), (0xb2, '†'), (0xb3, '‡'),
    (0xb4, '·'), (0xb6, '¶'), (0xb7, '•'), (0xb8, '‚'), (0xb9, '„'), (0xba, '”'), (0xbb, '»'), (0xbc, '…'), (0xbd, '‰'),
    (0xbf, '¿'), (0xd0, '—'), (0xe1, 'Æ'), (0xe3, 'ª'), (0xe8, 'Ł'), (0xe9, 'Ø'), (0xea, 'Œ'), (0xeb, 'º'), (0xf1, 'æ'),
    (0xf5, 'ı'), (0xf8, 'ł'), (0xf9, 'ø'), (0xfa, 'œ'), (0xfb, 'ß'),
];

/// ASCII 32~126 의 글리프 이름 (글자 · 숫자 말고).
#[rustfmt::skip]
const PUNCTUATION_NAMES: &[(&str, char)] = &[
    ("space", ' '), ("exclam", '!'), ("quotedbl", '"'), ("numbersign", '#'), ("dollar", '$'), ("percent", '%'),
    ("ampersand", '&'), ("quotesingle", '\''), ("parenleft", '('), ("parenright", ')'), ("asterisk", '*'), ("plus", '+'),
    ("comma", ','), ("hyphen", '-'), ("period", '.'), ("slash", '/'), ("zero", '0'), ("one", '1'), ("two", '2'),
    ("three", '3'), ("four", '4'), ("five", '5'), ("six", '6'), ("seven", '7'), ("eight", '8'), ("nine", '9'),
    ("colon", ':'), ("semicolon", ';'), ("less", '<'), ("equal", '='), ("greater", '>'), ("question", '?'), ("at", '@'),
    ("bracketleft", '['), ("backslash", '\\'), ("bracketright", ']'), ("asciicircum", '^'), ("underscore", '_'),
    ("grave", '`'), ("braceleft", '{'), ("bar", '|'), ("braceright", '}'), ("asciitilde", '~'),
    ("quoteright", '’'), ("quoteleft", '‘'), ("quotedblleft", '“'), ("quotedblright", '”'), ("quotesinglbase", '‚'),
    ("quotedblbase", '„'), ("endash", '–'), ("emdash", '—'), ("bullet", '•'), ("ellipsis", '…'), ("dagger", '†'),
    ("daggerdbl", '‡'), ("perthousand", '‰'), ("guilsinglleft", '‹'), ("guilsinglright", '›'), ("trademark", '™'),
    ("minus", '−'), ("fraction", '⁄'), ("fi", 'ﬁ'), ("fl", 'ﬂ'), ("ff", 'ﬀ'), ("ffi", 'ﬃ'), ("ffl", 'ﬄ'), ("Euro", '€'),
    ("OE", 'Œ'), ("oe", 'œ'), ("Scaron", 'Š'), ("scaron", 'š'), ("Zcaron", 'Ž'), ("zcaron", 'ž'), ("Ydieresis", 'Ÿ'),
    ("florin", 'ƒ'), ("circumflex", 'ˆ'), ("tilde", '˜'), ("dotlessi", 'ı'), ("Lslash", 'Ł'), ("lslash", 'ł'), ("middot", '·'),
];

/// U+00A0 부터 차례로.
const LATIN1_NAMES: &str = "nbspace exclamdown cent sterling currency yen brokenbar section dieresis copyright ordfeminine guillemotleft logicalnot sfthyphen registered macron degree plusminus twosuperior threesuperior acute mu paragraph periodcentered cedilla onesuperior ordmasculine guillemotright onequarter onehalf threequarters questiondown Agrave Aacute Acircumflex Atilde Adieresis Aring AE Ccedilla Egrave Eacute Ecircumflex Edieresis Igrave Iacute Icircumflex Idieresis Eth Ntilde Ograve Oacute Ocircumflex Otilde Odieresis multiply Oslash Ugrave Uacute Ucircumflex Udieresis Yacute Thorn germandbls agrave aacute acircumflex atilde adieresis aring ae ccedilla egrave eacute ecircumflex edieresis igrave iacute icircumflex idieresis eth ntilde ograve oacute ocircumflex otilde odieresis divide oslash ugrave uacute ucircumflex udieresis yacute thorn ydieresis";

fn glyph_text(name: &str) -> Option<String> {
    let name = name.split('.').next().unwrap_or(name);
    if name.len() == 1 && name.as_bytes()[0].is_ascii_alphabetic() {
        return Some(name.to_string());
    }
    if let Some((_, c)) = PUNCTUATION_NAMES.iter().find(|(n, _)| *n == name) {
        return Some(c.to_string());
    }
    if let Some(index) = LATIN1_NAMES.split(' ').position(|n| n == name) {
        return char::from_u32(0xa0 + index as u32).map(|c| c.to_string());
    }
    let hex = name.strip_prefix("uni").filter(|h| h.len() % 4 == 0 && !h.is_empty()).map(|h| (h, 4)).or_else(|| {
        name.strip_prefix('u').filter(|h| (4..=6).contains(&h.len())).map(|h| (h, h.len()))
    })?;
    let (digits, size) = hex;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    digits
        .as_bytes()
        .chunks(size)
        .map(|c| u32::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok().and_then(char::from_u32))
        .collect()
}

/// ToUnicode CMap 의 `bfchar` · `bfrange` → 코드 → 글.
/// 코드 → 글 표와, 상한 때문에 다 펼치지 못했는지.
fn parse_to_unicode(cmap: &[u8], budget: &Budget) -> (HashMap<u32, String>, bool) {
    let code = |bytes: &[u8]| bytes.iter().fold(0u32, |a, b| a.wrapping_mul(256).wrapping_add(u32::from(*b)));
    let units = |bytes: &[u8]| {
        bytes.chunks(2).take(MAX_TARGET_UNITS).map(|c| c.iter().fold(0u16, |a, b| a.wrapping_mul(256).wrapping_add(u16::from(*b)))).collect::<Vec<u16>>()
    };
    let target = |object: &Obj| match object {
        Obj::Str(bytes) => Some(String::from_utf16_lossy(&units(bytes))),
        Obj::Name(name) => glyph_text(name),
        _ => None,
    };
    let mut map = HashMap::new();
    let mut steps = 0usize;
    let mut truncated = false;
    // 코드 하나를 적는다 — 몫이 다하면 `false`.
    let mut add = |map: &mut HashMap<u32, String>, source: u32, text: String| {
        steps += 1;
        if steps > MAX_CMAP_STEPS || !budget.work(1 + text.len()) || !budget.take(&budget.kept, 32 + text.len()) {
            budget.short.set(true);
            truncated = true;
            return false;
        }
        map.insert(source, text);
        true
    };
    let mut lexer = Lexer::transient(cmap, budget);
    let mut mode = 0u8;
    let mut pending: Vec<Obj> = Vec::new();
    'read: while let Some(object) = lexer.next(0) {
        if pending.is_empty() {
            lexer.values = 0;
            lexer.bytes = 0;
        }
        match &object {
            Obj::Op(op) if op == "beginbfchar" => (mode, pending) = (1, Vec::new()),
            Obj::Op(op) if op == "beginbfrange" => (mode, pending) = (2, Vec::new()),
            Obj::Op(op) if op == "endbfchar" || op == "endbfrange" => mode = 0,
            Obj::Str(_) | Obj::Name(_) | Obj::Array(_) if mode > 0 => pending.push(object),
            _ => continue,
        }
        if mode == 1 && pending.len() == 2 {
            if let (Obj::Str(source), Some(text)) = (&pending[0], target(&pending[1])) {
                if !add(&mut map, code(source), text) {
                    break;
                }
            }
            pending.clear();
        } else if mode == 2 && pending.len() == 3 {
            if let (Obj::Str(low), Obj::Str(high)) = (&pending[0], &pending[1]) {
                let (low, high) = (code(low), code(high).min(code(low).saturating_add(65_535)));
                match &pending[2] {
                    Obj::Array(list) => {
                        for (source, item) in (low..=high).zip(list) {
                            if let Some(text) = target(item) {
                                if !add(&mut map, source, text) {
                                    break 'read;
                                }
                            }
                        }
                    }
                    Obj::Str(bytes) => {
                        let mut next = units(bytes);
                        for source in low..=high {
                            if !add(&mut map, source, String::from_utf16_lossy(&next)) {
                                break 'read;
                            }
                            if let Some(tail) = next.last_mut() {
                                *tail = tail.wrapping_add(1);
                            }
                        }
                    }
                    _ => {}
                }
            }
            pending.clear();
        }
    }
    (map, truncated)
}

// ---------------------------------------------------------------- 내용 해석

const MAX_FORM_DEPTH: usize = 12;

#[derive(Clone, Copy)]
struct Matrix([f64; 6]);

impl Matrix {
    const IDENTITY: Matrix = Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    fn shift(x: f64, y: f64) -> Matrix {
        Matrix([1.0, 0.0, 0.0, 1.0, x, y])
    }

    /// `self` 를 먼저, `next` 를 나중에.
    fn then(self, next: Matrix) -> Matrix {
        let (a, b) = (self.0, next.0);
        Matrix([
            a[0] * b[0] + a[1] * b[2],
            a[0] * b[1] + a[1] * b[3],
            a[2] * b[0] + a[3] * b[2],
            a[2] * b[1] + a[3] * b[3],
            a[4] * b[0] + a[5] * b[2] + b[4],
            a[4] * b[1] + a[5] * b[3] + b[5],
        ])
    }

    fn point(self, x: f64, y: f64) -> (f64, f64) {
        let m = self.0;
        (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
    }

    fn read(operands: &[Obj]) -> Option<Matrix> {
        let mut m = [0.0; 6];
        if operands.len() < 6 {
            return None;
        }
        for (slot, value) in m.iter_mut().zip(&operands[operands.len() - 6..]) {
            *slot = value.num()?;
        }
        Some(Matrix(m))
    }
}

#[derive(Clone)]
struct State {
    ctm: Matrix,
    char_space: f64,
    word_space: f64,
    stretch: f64,
    leading: f64,
    rise: f64,
    size: f64,
    font: Option<Rc<Font>>,
    /// 글꼴을 지정했는데 찾지 못했다.
    missing_font: bool,
}

impl Default for State {
    fn default() -> Self {
        State {
            ctm: Matrix::IDENTITY,
            char_space: 0.0,
            word_space: 0.0,
            stretch: 1.0,
            leading: 0.0,
            rise: 0.0,
            size: 1.0,
            font: None,
            missing_font: false,
        }
    }
}

/// 문자열 하나가 놓인 자리 — 글 방향을 기준으로 한 좌표.
struct Fragment {
    angle: i32,
    along: f64,
    end: f64,
    across: f64,
    size: f64,
    text: String,
}

struct Machine<'a, 'd> {
    doc: &'d Document<'a>,
    fragments: Vec<Fragment>,
    out: PageText,
    executed: usize,
    forms: HashSet<u32>,
    /// 다 펼치지 못한 글자표를 쓰는 글이 있다.
    truncated: bool,
}

impl<'a, 'd> Machine<'a, 'd> {
    fn new(doc: &'d Document<'a>) -> Self {
        Machine { doc, fragments: Vec::new(), out: PageText::default(), executed: 0, forms: HashSet::new(), truncated: false }
    }

    fn run(&mut self, content: &[u8], resources: &Dict, initial: State, depth: usize) {
        self.executed = self.executed.saturating_add(content.len());
        if self.executed > MAX_PAGE_BYTES {
            self.out.incomplete = true;
            return;
        }
        let mut lexer = Lexer::transient(content, &self.doc.budget);
        let mut operands: Vec<Obj> = Vec::new();
        let mut state = initial;
        let mut saved: Vec<State> = Vec::new();
        let mut text = Matrix::IDENTITY;
        let mut line = Matrix::IDENTITY;
        while let Some(object) = lexer.next(0) {
            let Obj::Op(op) = object else {
                if operands.len() > 512 {
                    operands.clear();
                    (lexer.values, lexer.bytes) = (0, 0);
                }
                operands.push(object);
                continue;
            };
            if self.fragments.len() >= MAX_PAGE_FRAGMENTS {
                self.out.incomplete = true;
                return;
            }
            let number = |from_end: usize| operands.len().checked_sub(from_end).and_then(|i| operands[i].num()).unwrap_or(0.0);
            match op.as_str() {
                "q" if saved.len() < 256 => saved.push(state.clone()),
                "Q" => {
                    if let Some(previous) = saved.pop() {
                        state = previous;
                    }
                }
                "cm" => {
                    if let Some(m) = Matrix::read(&operands) {
                        state.ctm = m.then(state.ctm);
                    }
                }
                "BT" => {
                    text = Matrix::IDENTITY;
                    line = Matrix::IDENTITY;
                }
                "Tc" => state.char_space = number(1),
                "Tw" => state.word_space = number(1),
                "Tz" => state.stretch = number(1) / 100.0,
                "TL" => state.leading = number(1),
                "Ts" => state.rise = number(1),
                "Tf" => {
                    state.size = number(1);
                    let name = operands.len().checked_sub(2).and_then(|i| operands[i].name()).unwrap_or("");
                    state.font = self.doc.font(resources, name);
                    state.missing_font = state.font.is_none();
                }
                "Td" | "TD" => {
                    if op == "TD" {
                        state.leading = -number(1);
                    }
                    line = Matrix::shift(number(2), number(1)).then(line);
                    text = line;
                }
                "Tm" => {
                    if let Some(m) = Matrix::read(&operands) {
                        line = m;
                        text = m;
                    }
                }
                "T*" => {
                    line = Matrix::shift(0.0, -state.leading).then(line);
                    text = line;
                }
                "Tj" => {
                    if let Some(Obj::Str(s)) = operands.last() {
                        self.show(s, &state, &mut text);
                    }
                }
                "'" | "\"" => {
                    if op == "\"" {
                        state.word_space = number(3);
                        state.char_space = number(2);
                    }
                    line = Matrix::shift(0.0, -state.leading).then(line);
                    text = line;
                    if let Some(Obj::Str(s)) = operands.last() {
                        self.show(s, &state, &mut text);
                    }
                }
                "TJ" => {
                    if let Some(Obj::Array(items)) = operands.last() {
                        for item in items {
                            match item {
                                Obj::Str(s) => self.show(s, &state, &mut text),
                                Obj::Num(n) => text = Matrix::shift(-n / 1000.0 * state.size * state.stretch, 0.0).then(text),
                                _ => {}
                            }
                        }
                    }
                }
                "Do" => {
                    let name = operands.last().and_then(Obj::name).unwrap_or("");
                    self.draw(name, resources, &state, depth);
                }
                "BI" => {
                    self.out.images += 1;
                    skip_inline_image(&mut lexer);
                }
                _ => {}
            }
            operands.clear();
            (lexer.values, lexer.bytes) = (0, 0);
        }
        // 몫이 다해 끊긴 것과 내용이 끝난 것을 가른다.
        self.out.incomplete |= lexer.values > lexer.max_values || lexer.bytes > lexer.max_bytes;
    }

    /// `Do` — 그림은 세고, 양식(Form)은 그 안의 글을 읽는다.
    fn draw(&mut self, name: &str, resources: &Dict, state: &State, depth: usize) {
        let entry = self.doc.get_dict(resources, "XObject").and_then(|x| x.get(name));
        let Some(entry) = entry else {
            self.out.incomplete = true;
            return;
        };
        let Obj::Stream(dict, start, end) = self.doc.resolve(entry) else {
            self.out.incomplete = true;
            return;
        };
        match dict.get("Subtype").and_then(Obj::name) {
            Some("Image") => self.out.images += 1,
            // 한 쪽의 상한을 넘었으면 양식을 더 풀지 않는다. 부르는 것 자체에도 값을 매긴다.
            Some("Form") if self.executed > MAX_PAGE_BYTES || !self.doc.budget.work(1024) => self.out.incomplete = true,
            Some("Form") => {
                let id = match entry {
                    Obj::Ref(id) => Some(*id),
                    _ => None,
                };
                // 자기를 부르는 양식은 한 번만.
                if depth >= MAX_FORM_DEPTH || id.is_some_and(|id| !self.forms.insert(id)) {
                    return;
                }
                match self.doc.decode(dict, *start, *end) {
                    Some((content, complete)) => {
                        self.out.incomplete |= !complete;
                        let matrix = self.doc.get(dict, "Matrix").and_then(Obj::array).and_then(Matrix::read).unwrap_or(Matrix::IDENTITY);
                        let mut inner = state.clone();
                        inner.ctm = matrix.then(state.ctm);
                        let own = self.doc.get_dict(dict, "Resources").unwrap_or(resources);
                        self.run(&content, own, inner, depth + 1);
                    }
                    None => self.out.incomplete = true,
                }
                if let Some(id) = id {
                    self.forms.remove(&id);
                }
            }
            _ => {}
        }
    }

    fn show(&mut self, bytes: &[u8], state: &State, text: &mut Matrix) {
        let mut shown = String::new();
        let mut advance = 0.0;
        let budget = &self.doc.budget;
        // 글자 하나가 수십 글자로 옮겨질 수 있어 뽑은 글에도 몫이 있다.
        let push = |shown: &mut String, piece: Option<String>, unreadable: &mut usize| {
            let piece = piece.unwrap_or_else(|| {
                *unreadable += 1;
                UNREADABLE.to_string()
            });
            let room = budget.take(&budget.text, piece.len()) && budget.work(1);
            if room {
                shown.push_str(&piece);
            }
            room
        };
        match &state.font {
            Some(font) => {
                self.truncated |= font.truncated;
                for code in font.split(bytes) {
                    self.out.guessed |= !font.to_unicode.contains_key(&code) && font.guesses(code);
                    if !push(&mut shown, font.text(code), &mut self.out.unreadable) {
                        self.out.incomplete = true;
                        break;
                    }
                    let space = if code == 32 && font.codes == CodeSize::One { state.word_space } else { 0.0 };
                    advance += (font.width(code) / 1000.0 * state.size + state.char_space + space) * state.stretch;
                }
            }
            None => {
                // 글꼴을 모른다 — ASCII 로만 된 글은 그대로 보되 짐작했다고 알리고, 그 밖은 옮기지 않는다.
                let ascii = bytes.iter().all(|b| (0x20..0x7f).contains(b) || matches!(b, b'\t' | b'\r' | b'\n'));
                self.out.guessed |= state.missing_font;
                for &b in bytes {
                    if !push(&mut shown, ascii.then(|| (b as char).to_string()), &mut self.out.unreadable) {
                        self.out.incomplete = true;
                        break;
                    }
                    advance += (0.5 * state.size + state.char_space) * state.stretch;
                }
            }
        }
        let before = text.then(state.ctm);
        *text = Matrix::shift(advance, 0.0).then(*text);
        let after = text.then(state.ctm);
        if shown.is_empty() {
            return;
        }
        let m = before.0;
        let length = m[0].hypot(m[1]);
        let (dx, dy) = if length > 1e-9 { (m[0] / length, m[1] / length) } else { (1.0, 0.0) };
        let size = (state.size.abs() * m[2].hypot(m[3])).max(0.01);
        let (x, y) = before.point(0.0, state.rise);
        let (x2, y2) = after.point(0.0, state.rise);
        self.fragments.push(Fragment {
            angle: (dy.atan2(dx).to_degrees() / 5.0).round() as i32,
            along: x * dx + y * dy,
            end: x2 * dx + y2 * dy,
            across: y * dx - x * dy,
            size,
            text: shown,
        });
    }

    /// 채운 양식 칸과 글상자 주석 — 쪽 내용에 없는 글이다.
    fn annotations(&mut self, page: &Dict) -> Vec<Fragment> {
        let doc = self.doc;
        let mut out = Vec::new();
        // 여러 칸이 긴 값 하나를 함께 가리킬 수 있다 — 복사하기 전에 몫에서 뺀다.
        let size = |v: &Obj| match v {
            Obj::Str(s) => s.len(),
            Obj::Name(s) => s.len(),
            _ => 0,
        };
        let fits = |v: &Obj| match v {
            Obj::Array(items) => items.iter().all(|i| doc.budget.take(&doc.budget.text, 2 + size(doc.resolve(i)))),
            other => doc.budget.take(&doc.budget.text, size(other)),
        };
        for entry in doc.get(page, "Annots").and_then(Obj::array).unwrap_or(&[]).iter().take(5_000) {
            let Some(annot) = doc.resolve(entry).dict() else { continue };
            // 숨김(2) · 화면에 안 보임(32).
            if doc.get_num(annot, "F").is_some_and(|f| f as i64 & (2 | 32) != 0) {
                continue;
            }
            // 칸 속성은 부모에게서 물려받는다.
            let inherited = |key: &str| {
                let mut node = annot;
                for _ in 0..8 {
                    if let Some(value) = doc.get(node, key) {
                        return Some(value);
                    }
                    node = doc.get_dict(node, "Parent")?;
                }
                None
            };
            let value = match doc.get_name(annot, "Subtype") {
                Some("FreeText") => doc.get(annot, "Contents").filter(|v| fits(v)).map(text_string),
                Some("Widget") => {
                    let flags = inherited("Ff").and_then(Obj::num).unwrap_or(0.0) as i64;
                    match inherited("FT").and_then(Obj::name) {
                        // 누름 단추(65536)는 값이 없다.
                        Some("Btn") if flags & 65536 == 0 => {
                            let on = doc
                                .get_name(annot, "AS")
                                .map_or_else(|| inherited("V").and_then(Obj::name).is_some_and(|v| v != "Off"), |s| s != "Off");
                            Some(if on { "[x]".to_string() } else { "[ ]".to_string() })
                        }
                        // 암호 칸(8192)은 옮기지 않는다.
                        Some("Tx") if flags & 8192 != 0 => None,
                        Some("Tx" | "Ch") => inherited("V").filter(|v| fits(v)).map(|v| match v {
                            Obj::Array(items) => items.iter().map(|i| text_string(doc.resolve(i))).collect::<Vec<_>>().join(", "),
                            other => text_string(other),
                        }),
                        _ => None,
                    }
                }
                _ => None,
            };
            let Some(value) = value.map(|v| v.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|v| !v.is_empty()) else {
                continue;
            };
            let rect: Vec<f64> = doc.get(annot, "Rect").and_then(Obj::array).unwrap_or(&[]).iter().filter_map(|n| doc.resolve(n).num()).collect();
            let [x0, y0, x1, y1] = rect[..] else { continue };
            let height = (y1 - y0).abs();
            out.push(Fragment {
                angle: 0,
                along: x0.min(x1),
                end: x0.max(x1),
                across: y0.min(y1) + height * 0.25,
                size: (height * 0.7).clamp(4.0, 12.0),
                text: value,
            });
        }
        out
    }

    /// 조각들을 줄로 모은다. 내용 순서를 지키되, 이어지는 조각의 밑줄 높이가 같으면 한 줄이다.
    fn finish(mut self, notes: Vec<Fragment>) -> PageText {
        let mut lines: Vec<Vec<Fragment>> = Vec::new();
        for fragment in std::mem::take(&mut self.fragments) {
            match lines.last_mut() {
                Some(line) if same_line(&line[0], &fragment, 0.45) => line.push(fragment),
                _ => lines.push(vec![fragment]),
            }
        }
        for note in notes {
            // 주석 수 × 줄 수만큼 견준다 — 몫이 다하면 남은 값은 끝에 붙인다.
            if !self.doc.budget.work(lines.len()) {
                lines.push(vec![note]);
                continue;
            }
            match lines.iter_mut().find(|line| same_line(&line[0], &note, 0.7)) {
                Some(line) => line.push(note),
                None => {
                    let at = lines.iter().position(|l| l[0].angle == 0 && l[0].across < note.across).unwrap_or(lines.len());
                    lines.insert(at, vec![note]);
                }
            }
        }
        self.out.incomplete |= self.doc.budget.work.get() == 0 || self.doc.budget.text.get() == 0;
        self.out.lines = lines.into_iter().map(join_line).filter(|l| !l.is_empty()).collect();
        self.out
    }
}

fn same_line(first: &Fragment, next: &Fragment, tolerance: f64) -> bool {
    first.angle == next.angle && (first.across - next.across).abs() <= tolerance * first.size.max(next.size)
}

fn join_line(mut line: Vec<Fragment>) -> String {
    line.sort_by(|a, b| a.along.partial_cmp(&b.along).unwrap_or(std::cmp::Ordering::Equal));
    let mut out = String::new();
    let mut previous: Option<&Fragment> = None;
    let mut reached = f64::MIN;
    for fragment in &line {
        if let Some(previous) = previous {
            if struck_twice(previous, fragment) {
                continue;
            }
            let gap = fragment.along - reached;
            if gap > 2.0 * fragment.size {
                out.truncate(out.trim_end().len());
                out.push('\t');
            } else if gap > 0.2 * fragment.size && !out.ends_with(' ') && !fragment.text.starts_with(' ') {
                out.push(' ');
            }
        }
        out.push_str(&fragment.text);
        reached = reached.max(fragment.end);
        previous = Some(fragment);
    }
    out.trim().to_string()
}

/// 굵게 보이려고 같은 자리에 두 번 그린 글인가. 앞 글의 너비보다 훨씬 덜 옮겨 찍은 것만 해당한다 —
/// 좁은 글자(`l` · `i` · 장평을 줄인 `1`)가 잇달아 나오는 것을 지우면 낱말과 금액이 바뀐다.
fn struck_twice(first: &Fragment, next: &Fragment) -> bool {
    let advance = (first.end - first.along).abs();
    first.text == next.text
        && (next.along - first.along).abs() < (0.1 * next.size).min(0.3 * advance)
        && (next.across - first.across).abs() < 0.1 * next.size
}

/// 인라인 그림의 이진 자료를 건너뛴다 — `ID` 뒤에서 홀로 선 `EI` 까지.
fn skip_inline_image(lexer: &mut Lexer) {
    while let Some(object) = lexer.next(0) {
        if matches!(&object, Obj::Op(op) if op == "ID") {
            break;
        }
    }
    let data = lexer.data;
    let mut at = lexer.at + 1;
    while let Some(found) = find(data, at, b"EI") {
        let alone = found > 0 && is_space(data[found - 1]) && data.get(found + 2).map_or(true, |b| is_space(*b) || is_delimiter(*b));
        if alone {
            lexer.at = found + 2;
            return;
        }
        at = found + 2;
    }
    lexer.at = data.len();
}

/// PDF 의 글 문자열 — UTF-16(BOM) · UTF-8(BOM) · 그 밖은 라틴.
fn text_string(object: &Obj) -> String {
    let bytes = match object {
        Obj::Str(bytes) => bytes,
        Obj::Name(name) => return name.clone(),
        _ => return String::new(),
    };
    if let Some(rest) = bytes.strip_prefix(&[0xfe, 0xff]) {
        let units: Vec<u16> = rest.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    bytes.iter().map(|b| *b as char).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_share_one_copy_of_inherited_resources() {
        let pdf = b"1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
            2 0 obj << /Type /Pages /Resources << /Font << >> >> /Kids [3 0 R 4 0 R 5 0 R] >> endobj\n\
            3 0 obj << /Type /Page >> endobj 4 0 obj << /Type /Page >> endobj 5 0 obj << /Type /Page >> endobj\n";
        let doc = Document::parse(pdf).unwrap();
        assert_eq!(doc.page_count(), 3);
        assert!(Rc::ptr_eq(&doc.pages[0].resources, &doc.pages[2].resources));
    }

    /// Y-02: `/Length` 가 `usize::MAX` 라도 덧셈이 넘치지 않고 끝 표시로 폴백한다.
    #[test]
    fn huge_declared_length_falls_back_to_endstream_without_panicking() {
        let pdf = b"1 0 obj\n<< /Length 18446744073709551615 >>\nstream\nabc\nendstream\nendobj\n";
        let doc = Document::parse(pdf).unwrap();
        let (bytes, _) = doc.decode_object(&Obj::Ref(1)).unwrap();
        assert_eq!(bytes, b"abc\n");
    }
}

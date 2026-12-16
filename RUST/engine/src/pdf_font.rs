//! TrueType 글꼴 읽기와 부분집합 — PDF 에 글꼴을 넣어 어느 뷰어에서나 같은 글자가 보이게 한다
//! (`BUG-005`). 글꼴을 넣지 않으면 뷰어마다 다른 대체 글꼴을 써서 글자가 겹치거나 빠진다.
//!
//! 부분집합은 글리프 번호를 바꾸지 않는다(쓰지 않는 윤곽만 비운다). 그래서 PDF 쪽은
//! `CIDToGIDMap /Identity` 로 끝난다.

use std::collections::{BTreeSet, HashMap};

/// 읽어 둔 TrueType(`glyf`) 글꼴 하나.
pub struct TrueType {
    data: Vec<u8>,
    tables: HashMap<[u8; 4], (usize, usize)>,
    units_per_em: u16,
    num_glyphs: u16,
    num_hmetrics: u16,
    long_loca: bool,
    cmap: Cmap,
}

#[derive(Clone, Copy)]
enum Cmap {
    /// 형식 4 (기본 다국어 평면).
    Segmented(usize),
    /// 형식 12 (전체 범위).
    Grouped(usize),
}

/// PDF 글꼴 설명에 쓰는 값 (1000 단위).
pub struct Metrics {
    pub bbox: [i64; 4],
    pub ascent: i64,
    pub descent: i64,
    pub cap_height: i64,
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(data.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn i16_at(data: &[u8], at: usize) -> Option<i16> {
    u16_at(data, at).map(|v| v as i16)
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

impl TrueType {
    /// `.ttf` 또는 `.ttc`(첫 글꼴). 윤곽 형식이 다르거나 넣기가 금지된 글꼴은 `None`.
    pub fn parse(data: Vec<u8>) -> Option<Self> {
        let base = if data.get(..4)? == b"ttcf" { u32_at(&data, 12)? as usize } else { 0 };
        let version = data.get(base..base + 4)?;
        if version != [0, 1, 0, 0] && version != b"true" {
            return None;
        }
        let count = u16_at(&data, base + 4)? as usize;
        let mut tables = HashMap::new();
        for i in 0..count {
            let record = base + 12 + i * 16;
            let tag: [u8; 4] = data.get(record..record + 4)?.try_into().ok()?;
            let offset = u32_at(&data, record + 8)? as usize;
            let length = u32_at(&data, record + 12)? as usize;
            if offset.checked_add(length)? > data.len() {
                return None;
            }
            tables.insert(tag, (offset, length));
        }
        let table = |tag: &[u8; 4]| tables.get(tag).map(|(o, _)| *o);
        let head = table(b"head")?;
        let hhea = table(b"hhea")?;
        let maxp = table(b"maxp")?;
        table(b"glyf")?;
        table(b"loca")?;
        table(b"hmtx")?;
        // 글꼴 제작자가 허용한 범위: 제한 라이선스 · 부분집합 금지 · 비트맵 전용은 쓰지 않는다.
        if let Some(os2) = table(b"OS/2") {
            let fs_type = u16_at(&data, os2 + 8)?;
            if fs_type & 0x000F == 0x0002 || fs_type & 0x0300 != 0 {
                return None;
            }
        }
        let cmap = choose_cmap(&data, table(b"cmap")?)?;
        let units_per_em = u16_at(&data, head + 18)?.max(1);
        let long_loca = i16_at(&data, head + 50)? != 0;
        let num_glyphs = u16_at(&data, maxp + 4)?;
        let num_hmetrics = u16_at(&data, hhea + 34)?.max(1);
        Some(TrueType { data, tables, units_per_em, num_glyphs, num_hmetrics, long_loca, cmap })
    }

    fn table(&self, tag: &[u8; 4]) -> Option<&[u8]> {
        let (offset, length) = *self.tables.get(tag)?;
        self.data.get(offset..offset + length)
    }

    /// 글자의 글리프 번호 — 없으면 `None`.
    pub fn glyph(&self, ch: char) -> Option<u16> {
        let code = ch as u32;
        let glyph = match self.cmap {
            Cmap::Segmented(at) => self.glyph_segmented(at, u16::try_from(code).ok()?),
            Cmap::Grouped(at) => self.glyph_grouped(at, code),
        }?;
        (glyph != 0 && glyph < self.num_glyphs).then_some(glyph)
    }

    fn glyph_segmented(&self, at: usize, code: u16) -> Option<u16> {
        let data = &self.data;
        let segments = u16_at(data, at + 6)? as usize / 2;
        let ends = at + 14;
        let starts = ends + segments * 2 + 2;
        let deltas = starts + segments * 2;
        let offsets = deltas + segments * 2;
        for i in 0..segments {
            if u16_at(data, ends + i * 2)? < code {
                continue;
            }
            let start = u16_at(data, starts + i * 2)?;
            if start > code {
                return None;
            }
            let delta = u16_at(data, deltas + i * 2)?;
            let range = u16_at(data, offsets + i * 2)? as usize;
            if range == 0 {
                return Some(code.wrapping_add(delta));
            }
            let glyph = u16_at(data, offsets + i * 2 + range + (code - start) as usize * 2)?;
            return Some(if glyph == 0 { 0 } else { glyph.wrapping_add(delta) });
        }
        None
    }

    fn glyph_grouped(&self, at: usize, code: u32) -> Option<u16> {
        let data = &self.data;
        let (mut low, mut high) = (0usize, u32_at(data, at + 12)? as usize);
        while low < high {
            let mid = (low + high) / 2;
            let group = at + 16 + mid * 12;
            let (start, end) = (u32_at(data, group)?, u32_at(data, group + 4)?);
            if code < start {
                high = mid;
            } else if code > end {
                low = mid + 1;
            } else {
                return u32_at(data, group + 8)?.checked_add(code - start).and_then(|glyph| u16::try_from(glyph).ok());
            }
        }
        None
    }

    /// 글리프 너비 (1000 단위).
    pub fn width(&self, glyph: u16) -> u32 {
        let index = glyph.min(self.num_hmetrics - 1) as usize;
        let advance = self
            .table(b"hmtx")
            .and_then(|t| u16_at(t, index * 4))
            .unwrap_or(self.units_per_em);
        (advance as u32 * 1000 + self.units_per_em as u32 / 2) / self.units_per_em as u32
    }

    pub fn metrics(&self) -> Option<Metrics> {
        let head = self.table(b"head")?;
        let hhea = self.table(b"hhea")?;
        let scale = |v: i16| v as i64 * 1000 / self.units_per_em as i64;
        let ascent = scale(i16_at(hhea, 4)?);
        let cap_height = self
            .table(b"OS/2")
            .filter(|t| u16_at(t, 0).unwrap_or(0) >= 2)
            .and_then(|t| i16_at(t, 88))
            .map(scale)
            .unwrap_or(ascent * 7 / 10);
        Some(Metrics {
            bbox: [
                scale(i16_at(head, 36)?),
                scale(i16_at(head, 38)?),
                scale(i16_at(head, 40)?),
                scale(i16_at(head, 42)?),
            ],
            ascent,
            descent: scale(i16_at(hhea, 6)?),
            cap_height,
        })
    }

    fn glyph_data(&self, glyph: u16) -> Option<&[u8]> {
        let loca = self.table(b"loca")?;
        let glyf = self.table(b"glyf")?;
        let at = |i: usize| -> Option<usize> {
            if self.long_loca {
                u32_at(loca, i * 4).map(|v| v as usize)
            } else {
                u16_at(loca, i * 2).map(|v| v as usize * 2)
            }
        };
        glyf.get(at(glyph as usize)?..at(glyph as usize + 1)?)
    }

    /// 합성 글리프가 참조하는 글리프.
    fn components(&self, glyph: u16) -> Vec<u16> {
        let Some(data) = self.glyph_data(glyph) else {
            return Vec::new();
        };
        if i16_at(data, 0).unwrap_or(0) >= 0 {
            return Vec::new();
        }
        let mut found = Vec::new();
        let mut at = 10;
        while let (Some(flags), Some(index)) = (u16_at(data, at), u16_at(data, at + 2)) {
            found.push(index);
            at += 4 + if flags & 0x0001 != 0 { 4 } else { 2 };
            at += if flags & 0x0008 != 0 {
                2
            } else if flags & 0x0040 != 0 {
                4
            } else if flags & 0x0080 != 0 {
                8
            } else {
                0
            };
            if flags & 0x0020 == 0 {
                break;
            }
        }
        found
    }

    /// `used` 글리프(와 그 부품)만 윤곽을 가진 글꼴 파일을 만든다.
    pub fn subset(&self, used: &BTreeSet<u16>) -> Option<Vec<u8>> {
        let mut keep: BTreeSet<u16> = used.iter().copied().filter(|g| *g < self.num_glyphs).collect();
        keep.insert(0);
        let mut pending: Vec<u16> = keep.iter().copied().collect();
        while let Some(glyph) = pending.pop() {
            for part in self.components(glyph) {
                if part < self.num_glyphs && keep.insert(part) {
                    pending.push(part);
                }
            }
        }
        let count = *keep.iter().next_back()? as usize + 1;

        let mut glyf = Vec::new();
        let mut loca = Vec::with_capacity((count + 1) * 4);
        for glyph in 0..count as u16 {
            loca.extend((glyf.len() as u32).to_be_bytes());
            if keep.contains(&glyph) {
                glyf.extend_from_slice(self.glyph_data(glyph)?);
                while glyf.len() % 4 != 0 {
                    glyf.push(0);
                }
            }
        }
        loca.extend((glyf.len() as u32).to_be_bytes());

        let metrics = (self.num_hmetrics as usize).min(count);
        let hmtx_len = metrics * 4 + (count - metrics) * 2;
        let hmtx = self.table(b"hmtx")?.get(..hmtx_len)?.to_vec();
        let mut head = self.table(b"head")?.to_vec();
        head.get_mut(8..12)?.copy_from_slice(&[0; 4]);
        head.get_mut(50..52)?.copy_from_slice(&1u16.to_be_bytes());
        let mut hhea = self.table(b"hhea")?.to_vec();
        hhea.get_mut(34..36)?.copy_from_slice(&(metrics as u16).to_be_bytes());
        let mut maxp = self.table(b"maxp")?.to_vec();
        maxp.get_mut(4..6)?.copy_from_slice(&(count as u16).to_be_bytes());

        let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![
            (*b"glyf", glyf),
            (*b"head", head),
            (*b"hhea", hhea),
            (*b"hmtx", hmtx),
            (*b"loca", loca),
            (*b"maxp", maxp),
        ];
        for tag in [b"cvt ", b"fpgm", b"prep"] {
            if let Some(table) = self.table(tag) {
                tables.push((*tag, table.to_vec()));
            }
        }
        tables.sort_by_key(|(tag, _)| *tag);
        Some(assemble(&tables))
    }
}

fn choose_cmap(data: &[u8], cmap: usize) -> Option<Cmap> {
    let count = u16_at(data, cmap + 2)? as usize;
    let mut segmented = None;
    for i in 0..count {
        let record = cmap + 4 + i * 8;
        let platform = u16_at(data, record)?;
        let encoding = u16_at(data, record + 2)?;
        if !(platform == 0 || (platform == 3 && matches!(encoding, 1 | 10))) {
            continue;
        }
        let at = cmap + u32_at(data, record + 4)? as usize;
        match u16_at(data, at)? {
            12 => return Some(Cmap::Grouped(at)),
            4 => segmented = Some(Cmap::Segmented(at)),
            _ => {}
        }
    }
    segmented
}

fn checksum(data: &[u8]) -> u32 {
    data.chunks(4).fold(0u32, |sum, chunk| {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum.wrapping_add(u32::from_be_bytes(word))
    })
}

fn assemble(tables: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let count = tables.len() as u16;
    let power = 15 - count.max(1).leading_zeros() as u16;
    let search = 16u16 << power;
    let mut out = vec![0, 1, 0, 0];
    out.extend(count.to_be_bytes());
    out.extend(search.to_be_bytes());
    out.extend(power.to_be_bytes());
    out.extend((count * 16 - search).to_be_bytes());
    let mut offset = 12 + tables.len() * 16;
    let mut head_at = None;
    for (tag, data) in tables {
        out.extend(tag);
        out.extend(checksum(data).to_be_bytes());
        out.extend((offset as u32).to_be_bytes());
        out.extend((data.len() as u32).to_be_bytes());
        if tag == b"head" {
            head_at = Some(offset);
        }
        offset += (data.len() + 3) & !3;
    }
    for (_, data) in tables {
        out.extend(data);
        while out.len() % 4 != 0 {
            out.push(0);
        }
    }
    if let Some(at) = head_at {
        let adjustment = 0xB1B0_AFBAu32.wrapping_sub(checksum(&out));
        if let Some(slot) = out.get_mut(at + 8..at + 12) {
            slot.copy_from_slice(&adjustment.to_be_bytes());
        }
    }
    out
}

/// 이 컴퓨터에서 찾는 글꼴 후보 — 앞의 것이 우선. 한글 → 기호 → 중국어 · 일본어 순.
pub fn system_font_candidates() -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    if cfg!(windows) {
        let root = std::env::var("SystemRoot")
            .or_else(|_| std::env::var("WINDIR"))
            .unwrap_or_else(|_| "C:\\Windows".to_string());
        for name in ["malgun.ttf", "gulim.ttc", "seguisym.ttf", "msyh.ttc", "msgothic.ttc"] {
            found.push(std::path::Path::new(&root).join("Fonts").join(name));
        }
    } else {
        for path in [
            "/System/Library/Fonts/Supplemental/AppleGothic.ttf",
            "/Library/Fonts/Arial Unicode.ttf",
            "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
            "/usr/share/fonts/truetype/nanum/NanumGothic.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        ] {
            found.push(std::path::PathBuf::from(path));
        }
    }
    found.retain(|p| p.is_file());
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first_system_font() -> Option<TrueType> {
        system_font_candidates()
            .into_iter()
            .find_map(|p| std::fs::read(p).ok().and_then(TrueType::parse))
    }

    /// X-09: 시작 글리프가 u32 끝에 가까운 손상 글꼴도 패닉·래핑 없이 `None`.
    #[test]
    fn x09_grouped_cmap_with_a_huge_start_glyph_does_not_overflow() {
        let group = |start: u32, end: u32, glyph: u32| {
            let mut data = vec![0u8; 12];
            data.extend(1u32.to_be_bytes()); // 그룹 수
            for value in [start, end, glyph] {
                data.extend(value.to_be_bytes());
            }
            TrueType {
                data,
                tables: HashMap::new(),
                units_per_em: 1000,
                num_glyphs: 1,
                num_hmetrics: 1,
                long_loca: false,
                cmap: Cmap::Grouped(0),
            }
        };
        assert_eq!(group(0x10, 0x20, 0xFFFF_FFF0).glyph_grouped(0, 0x20), None);
        assert_eq!(group(0x10, 0x20, 5).glyph_grouped(0, 0x12), Some(7));
    }

    #[test]
    fn rejects_non_truetype_data() {
        assert!(TrueType::parse(b"not a font".to_vec()).is_none());
        assert!(TrueType::parse(vec![]).is_none());
        assert!(TrueType::parse(b"OTTO\0\0\0\0\0\0\0\0".to_vec()).is_none());
    }

    #[test]
    fn subset_is_a_smaller_readable_font_with_the_same_glyphs() {
        // 글꼴이 없는 환경(최소 리눅스 등)에서는 확인할 대상이 없다.
        let Some(font) = first_system_font() else { return };
        let text = "ABC xyz 123";
        let used: BTreeSet<u16> = text.chars().filter_map(|c| font.glyph(c)).collect();
        assert!(!used.is_empty());
        let subset = font.subset(&used).expect("부분집합");
        assert!(subset.len() < font.data.len() / 4, "{} / {}", subset.len(), font.data.len());
        // cmap 이 없으므로 표만 확인한다 — 쓴 글리프의 윤곽이 원본과 같아야 한다.
        let count = u16::from_be_bytes([subset[4], subset[5]]) as usize;
        let mut tables = HashMap::new();
        for i in 0..count {
            let r = 12 + i * 16;
            let tag: [u8; 4] = subset[r..r + 4].try_into().unwrap();
            tables.insert(tag, (u32_at(&subset, r + 8).unwrap() as usize, u32_at(&subset, r + 12).unwrap() as usize));
        }
        assert_eq!(checksum(&subset), 0xB1B0_AFBA);
        let (loca, _) = tables[b"loca"];
        let (glyf, _) = tables[b"glyf"];
        for glyph in used {
            let start = u32_at(&subset, loca + glyph as usize * 4).unwrap() as usize;
            let original = font.glyph_data(glyph).unwrap();
            assert_eq!(&subset[glyf + start..glyf + start + original.len()], original);
        }
    }
}

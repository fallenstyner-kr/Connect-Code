//! 스크린샷 축소(박스 필터)와 PNG 인코딩 연결. opensky `capture.js` 의 `fit` 과 같은 비율 규칙이다.
use super::driver::{DesktopError, Frame, Rect};

/// 긴 변을 `max_edge` 이하로 맞춘 새 크기. 이미 작거나 같으면 그대로다 (`k = min(1, max_edge / long)`).
pub fn fit_size(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    let long = width.max(height);
    if long == 0 || long <= max_edge || max_edge == 0 {
        return (width, height);
    }
    let scale = |v: u32| -> u32 { (((u64::from(v) * u64::from(max_edge)) + u64::from(long) / 2) / u64::from(long)).max(1) as u32 };
    (scale(width), scale(height))
}

/// BGRA 프레임을 긴 변 ≤ `max_edge` 로 줄여 RGB 로 돌려준다. 이미 작으면 채널 순서만 바꾼다.
pub fn downscale_to_rgb(frame: &Frame, max_edge: u32) -> (u32, u32, Vec<u8>) {
    let (w, h) = (frame.width as usize, frame.height as usize);
    let (nw, nh) = fit_size(frame.width, frame.height, max_edge);
    if (nw, nh) == (frame.width, frame.height) {
        let mut rgb = Vec::with_capacity(w * h * 3);
        for px in frame.bgra.chunks_exact(4) {
            rgb.extend_from_slice(&[px[2], px[1], px[0]]);
        }
        return (nw, nh, rgb);
    }
    let (nw_us, nh_us) = (nw as usize, nh as usize);
    let mut rgb = Vec::with_capacity(nw_us * nh_us * 3);
    // 대상 열 u 가 덮는 원본 열 범위 [x0, x1) — 최소 한 칸.
    let columns: Vec<(usize, usize)> =
        (0..nw_us).map(|u| (u * w / nw_us, (((u + 1) * w) / nw_us).max(u * w / nw_us + 1).min(w))).collect();
    let mut sums = vec![[0u32; 3]; nw_us];
    for v in 0..nh_us {
        let y0 = v * h / nh_us;
        let y1 = (((v + 1) * h) / nh_us).max(y0 + 1).min(h);
        sums.fill([0; 3]);
        // 원본 행을 한 번씩 앞에서부터 읽는다(캐시).
        for y in y0..y1 {
            let row = &frame.bgra[y * w * 4..(y + 1) * w * 4];
            for (sum, &(x0, x1)) in sums.iter_mut().zip(&columns) {
                for px in row[x0 * 4..x1 * 4].chunks_exact(4) {
                    sum[0] += u32::from(px[0]);
                    sum[1] += u32::from(px[1]);
                    sum[2] += u32::from(px[2]);
                }
            }
        }
        for (sum, &(x0, x1)) in sums.iter().zip(&columns) {
            let area = ((y1 - y0) * (x1 - x0)) as u32;
            rgb.extend_from_slice(&[(sum[2] / area) as u8, (sum[1] / area) as u8, (sum[0] / area) as u8]);
        }
    }
    (nw, nh, rgb)
}

/// 모델에 보낼 이미지 — `quality` 가 있으면 JPEG(Windows), 없거나 만들지 못하면 PNG.
/// 반환: (MIME, 바이트, 너비, 높이).
pub fn encode(frame: &Frame, max_edge: u32, quality: Option<f32>) -> Result<(&'static str, Vec<u8>, u32, u32), DesktopError> {
    #[cfg(windows)]
    if let Some(quality) = quality {
        if frame.width != 0 && frame.height != 0 && frame.bgra.len() == frame.width as usize * frame.height as usize * 4 {
            let (w, h, rgb) = downscale_to_rgb(frame, max_edge);
            if let Ok(jpeg) = super::windows::wic::jpeg(w, h, &rgb, quality) {
                return Ok(("image/jpeg", jpeg, w, h));
            }
        }
    }
    let _ = quality;
    to_png(frame, max_edge).map(|(png, w, h)| ("image/png", png, w, h))
}

/// plan2 P2-25: 첨부 이미지의 긴 변 한도와 크기 목표. 이 안이면 원본을 그대로 보낸다.
const ATTACH_MAX_EDGE: u32 = 1_568;
const ATTACH_MAX_BYTES: usize = 1_500_000;
/// 이보다 화소가 많은 그림은 풀지도 보내지도 않는다(압축 폭탄).
pub const MAX_PIXELS: u64 = 50_000_000;

/// 파일 머리로 본 형식 — 확장자가 틀린 그림(이름만 `.png` 인 BMP)을 가린다.
pub fn content_mime(bytes: &[u8]) -> Option<&'static str> {
    const MARKS: &[(&[u8], &str)] = &[
        (b"\x89PNG", "image/png"),
        (b"\xFF\xD8\xFF", "image/jpeg"),
        (b"GIF8", "image/gif"),
        (b"BM", "image/bmp"),
        (b"II*\0", "image/tiff"),
        (b"MM\0*", "image/tiff"),
        (b"\0\0\x01\0", "image/x-icon"),
    ];
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return Some("image/webp");
    }
    MARKS.iter().find(|(mark, _)| bytes.starts_with(mark)).map(|(_, mime)| *mime)
}

/// 그림의 가로·세로 — 화소는 풀지 않는다. 읽지 못하면 `None`.
pub fn pixel_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if let Some(meta) = crate::image_sniff::sniff(bytes) {
        return Some((meta.width, meta.height));
    }
    #[cfg(windows)]
    return super::windows::wic::size(bytes);
    #[cfg(not(windows))]
    None
}

/// TIFF 에 든 장 수. TIFF 가 아니면 0.
pub fn tiff_pages(bytes: &[u8]) -> u32 {
    let Some(tiff) = Tiff::new(bytes) else { return 0 };
    let (mut at, mut pages) = (tiff.u32_at(4).unwrap_or(0) as usize, 0);
    while at != 0 && pages < 1_000 {
        let Some(count) = tiff.u16_at(at) else { break };
        pages += 1;
        at = tiff.u32_at(at + 2 + usize::from(count) * 12).unwrap_or(0) as usize;
    }
    pages
}

/// TIFF 머리(EXIF 도 같은 모양)를 읽는다.
struct Tiff<'a> {
    bytes: &'a [u8],
    little: bool,
}

impl<'a> Tiff<'a> {
    fn new(bytes: &'a [u8]) -> Option<Self> {
        let little = bytes.starts_with(b"II*\0");
        (little || bytes.starts_with(b"MM\0*")).then_some(Self { bytes, little })
    }

    fn u16_at(&self, i: usize) -> Option<u16> {
        let b = self.bytes.get(i..i + 2)?;
        Some(if self.little { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) })
    }

    fn u32_at(&self, i: usize) -> Option<u32> {
        let b = self.bytes.get(i..i + 4)?;
        let raw = [b[0], b[1], b[2], b[3]];
        Some(if self.little { u32::from_le_bytes(raw) } else { u32::from_be_bytes(raw) })
    }

    /// 첫 IFD 의 방향 표지(1~8), 없으면 0.
    fn orientation(&self) -> u16 {
        let Some(ifd) = self.u32_at(4).map(|v| v as usize) else { return 0 };
        let count = self.u16_at(ifd).unwrap_or(0).min(64);
        (0..usize::from(count))
            .map(|n| ifd + 2 + n * 12)
            .find(|&entry| self.u16_at(entry) == Some(0x0112))
            .and_then(|entry| self.u16_at(entry + 8))
            .unwrap_or(0)
    }
}

/// 방향 표지를 바로 세우는 시계 방향 90° 회전 횟수. 뒤집힌 방향은 `None`.
fn turns_for(orientation: u16) -> Option<u8> {
    match orientation {
        0 | 1 => Some(0),
        3 => Some(2),
        6 => Some(1),
        8 => Some(3),
        _ => None,
    }
}

/// 아이콘에 든 것 중 가장 큰 그림의 `(순번, 바이트)` — 첫 장은 흔히 16×16 이다.
fn largest_icon(bytes: &[u8]) -> Option<(u32, &[u8])> {
    let count = usize::from(u16::from_le_bytes([*bytes.get(4)?, *bytes.get(5)?]));
    let entries = (0..count.min(256)).filter_map(|i| {
        let e = bytes.get(6 + 16 * i..22 + 16 * i)?;
        let edge = |v: u8| if v == 0 { 256u32 } else { u32::from(v) };
        let depth = u16::from_le_bytes([e[6], e[7]]);
        let size = u32::from_le_bytes([e[8], e[9], e[10], e[11]]) as usize;
        let start = u32::from_le_bytes([e[12], e[13], e[14], e[15]]) as usize;
        let data = bytes.get(start..start.checked_add(size)?)?;
        Some(((edge(e[0]) * edge(e[1]), depth), i as u32, data))
    });
    entries.max_by_key(|(key, ..)| *key).map(|(_, index, data)| (index, data))
}

/// 큰 첨부 이미지를 줄인 JPEG — 줄일 필요가 없거나, 읽지 못하면 `None`(원본 사용). 화소가 한도 안이면
/// 바이트가 줄어들 때만 바꾼다(화소가 넘으면 비전 토큰이 문제라 크기와 무관하게 줄인다).
/// Windows 밖에서는 항상 `None`.
pub fn shrink_for_model(bytes: &[u8]) -> Option<Vec<u8>> {
    #[cfg(windows)]
    {
        // 다시 인코딩하면 EXIF 가 사라진다 — 방향 표지는 미리 돌리고, 뒤집힌 방향은 손대지 않는다.
        let turns = turns_for(exif_orientation(bytes))?;
        let wide = crate::image_sniff::sniff(bytes).is_some_and(|m| m.width.max(m.height) > ATTACH_MAX_EDGE);
        if !wide && bytes.len() <= ATTACH_MAX_BYTES {
            return None;
        }
        let (width, height, bgra) = super::windows::wic::decode(bytes, 0, turns)?;
        let (w, h, rgb) = downscale_to_rgb(&Frame { width, height, bgra }, ATTACH_MAX_EDGE);
        let mut jpeg = super::windows::wic::jpeg(w, h, &rgb, 0.8).ok()?;
        if jpeg.len() > ATTACH_MAX_BYTES {
            jpeg = super::windows::wic::jpeg(w, h, &rgb, 0.6).ok()?;
        }
        (wide || jpeg.len() < bytes.len()).then_some(jpeg)
    }
    #[cfg(not(windows))]
    {
        let _ = bytes;
        None
    }
}

/// 서버가 받지 않는 형식(BMP·TIFF·ICO)을 PNG 로 — 크면 줄이고, PNG 가 커지면 JPEG 로. 읽지 못하거나
/// Windows 밖이면 `None`.
pub fn convert_for_model(bytes: &[u8]) -> Option<(&'static str, Vec<u8>)> {
    #[cfg(windows)]
    {
        let (mut index, mut turns) = (0, 0);
        match content_mime(bytes) {
            Some("image/x-icon") => {
                let (largest, data) = largest_icon(bytes)?;
                // PNG 로 든 아이콘은 그대로 보낼 수 있다(WIC 는 32비트가 아닌 PNG 아이콘을 읽지 못한다).
                if content_mime(data) == Some("image/png") {
                    let (w, h) = pixel_size(data)?;
                    if u64::from(w) * u64::from(h) > MAX_PIXELS {
                        return None;
                    }
                    return Some(match shrink_for_model(data) {
                        Some(jpeg) => ("image/jpeg", jpeg),
                        None => ("image/png", data.to_vec()),
                    });
                }
                index = largest;
            }
            // 뒤집힌 방향은 드물어 그대로 둔다.
            Some("image/tiff") => turns = Tiff::new(bytes).and_then(|t| turns_for(t.orientation())).unwrap_or(0),
            _ => {}
        }
        let (width, height, bgra) = super::windows::wic::decode(bytes, index, turns)?;
        let frame = Frame { width, height, bgra };
        let (png, w, h) = to_png(&frame, ATTACH_MAX_EDGE).ok()?;
        if png.len() <= ATTACH_MAX_BYTES {
            return Some(("image/png", png));
        }
        let (_, _, rgb) = downscale_to_rgb(&frame, ATTACH_MAX_EDGE);
        super::windows::wic::jpeg(w, h, &rgb, 0.85).ok().map(|jpeg| ("image/jpeg", jpeg))
    }
    #[cfg(not(windows))]
    {
        let _ = bytes;
        None
    }
}

/// JPEG 의 EXIF 방향값(1~8). JPEG 가 아니거나 표지가 없으면 0.
fn exif_orientation(bytes: &[u8]) -> u16 {
    let Some(at) = bytes.get(..bytes.len().min(65_536)).and_then(|head| head.windows(6).position(|w| w == b"Exif\0\0")) else {
        return 0;
    };
    if !bytes.starts_with(&[0xFF, 0xD8]) {
        return 0;
    }
    Tiff::new(&bytes[at + 6..]).map_or(0, |tiff| tiff.orientation())
}

/// 프레임 → PNG(축소 포함). 반환: (png 바이트, 너비, 높이).
pub fn to_png(frame: &Frame, max_edge: u32) -> Result<(Vec<u8>, u32, u32), DesktopError> {
    if frame.width == 0 || frame.height == 0 || frame.bgra.len() != frame.width as usize * frame.height as usize * 4 {
        return Err(DesktopError::CaptureUnavailable("the captured frame has an invalid size".into()));
    }
    let (w, h, rgb) = downscale_to_rgb(frame, max_edge);
    // 화면 이미지는 가로로 매끄러워 Sub 필터가 크기를 크게 줄인다.
    let png = crate::cowork::encode_png_rgb(w, h, &rgb, crate::cowork::PngFilter::Sub, flate2::Compression::fast())
        .map_err(|e| DesktopError::Os(e.to_string()))?;
    Ok((png, w, h))
}

/// 모델이 볼 필요 없는 영역(Connect Code 자기 창)을 검게 칠한다. `origin` 은 프레임 왼쪽 위가 놓인 화면 좌표다.
/// 프레임 밖은 잘라 내고, 칠한 사각형이 하나라도 있었는지 돌려준다.
pub fn mask_rects(frame: &mut Frame, origin: (i32, i32), rects: &[Rect]) -> bool {
    if frame.bgra.len() != frame.width as usize * frame.height as usize * 4 {
        return false;
    }
    let mut painted = false;
    for r in rects {
        let x0 = (r.x - origin.0).clamp(0, frame.width as i32);
        let y0 = (r.y - origin.1).clamp(0, frame.height as i32);
        let x1 = (r.x + r.width - origin.0).clamp(0, frame.width as i32);
        let y1 = (r.y + r.height - origin.1).clamp(0, frame.height as i32);
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        painted = true;
        for y in y0..y1 {
            let row = y as usize * frame.width as usize;
            for px in frame.bgra[(row + x0 as usize) * 4..(row + x1 as usize) * 4].chunks_exact_mut(4) {
                px.copy_from_slice(&[0, 0, 0, 255]);
            }
        }
    }
    painted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, bgra: [u8; 4]) -> Frame {
        Frame { width: w, height: h, bgra: bgra.iter().copied().cycle().take(w as usize * h as usize * 4).collect() }
    }

    #[test]
    fn small_frame_keeps_size() {
        let f = solid(100, 50, [1, 2, 3, 255]);
        let (w, h, rgb) = downscale_to_rgb(&f, 1440);
        assert_eq!((w, h), (100, 50));
        assert_eq!(&rgb[0..3], &[3, 2, 1], "BGRA → RGB");
    }

    #[test]
    fn wide_frame_fits_max_edge() {
        assert_eq!(fit_size(2560, 1440, 1440), (1440, 810));
        assert_eq!(fit_size(1440, 2560, 1440), (810, 1440), "세로가 긴 화면도 긴 변 기준");
        assert_eq!(fit_size(1920, 1080, 1440), (1440, 810));
        assert_eq!(fit_size(10, 1, 4), (4, 1), "최소 1px");
    }

    #[test]
    fn box_filter_averages_two_by_two() {
        // 위 줄 검정 · 아래 줄 흰색
        let mut f = solid(2, 2, [0, 0, 0, 255]);
        for i in 8..16 {
            f.bgra[i] = 255;
        }
        let (w, h, rgb) = downscale_to_rgb(&f, 1);
        assert_eq!((w, h), (1, 1));
        assert!((127..=128).contains(&rgb[0]), "{rgb:?}");
        assert_eq!(rgb[0], rgb[1]);
        assert_eq!(rgb[1], rgb[2]);
    }

    #[test]
    fn solid_color_stays_the_same_color_after_scaling() {
        let f = solid(300, 200, [40, 90, 200, 255]); // B G R
        let (w, h, rgb) = downscale_to_rgb(&f, 100);
        assert_eq!((w, h), (100, 67));
        assert!(rgb.chunks_exact(3).all(|p| p == [200, 90, 40]));
    }

    #[test]
    fn png_has_signature_and_dimensions() {
        let f = solid(300, 200, [10, 20, 30, 255]);
        let (png, w, h) = to_png(&f, 150).unwrap();
        assert_eq!((w, h), (150, 100));
        assert_eq!(&png[0..8], &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
        assert_eq!(u32::from_be_bytes([png[16], png[17], png[18], png[19]]), 150);
        assert_eq!(u32::from_be_bytes([png[20], png[21], png[22], png[23]]), 100);
    }

    #[test]
    fn invalid_frame_is_an_error_not_an_image() {
        let bad = Frame { width: 4, height: 4, bgra: vec![0; 10] };
        assert!(to_png(&bad, 100).is_err());
    }

    #[test]
    fn mask_paints_only_the_given_rectangles_and_clips_to_the_frame() {
        let mut f = solid(10, 10, [200, 100, 50, 255]);
        let painted = mask_rects(&mut f, (0, 0), &[Rect { x: 8, y: 8, width: 10, height: 10 }, Rect { x: 2, y: 2, width: 2, height: 1 }]);
        assert!(painted);
        let px = |x: usize, y: usize| &f.bgra[(y * 10 + x) * 4..(y * 10 + x) * 4 + 4];
        assert_eq!(px(9, 9), &[0, 0, 0, 255], "밖으로 나간 사각형도 안쪽은 칠한다");
        assert_eq!(px(2, 2), &[0, 0, 0, 255]);
        assert_eq!(px(3, 2), &[0, 0, 0, 255]);
        assert_eq!(px(4, 2), &[200, 100, 50, 255], "사각형 밖은 그대로");
        assert_eq!(px(0, 0), &[200, 100, 50, 255]);
    }

    #[test]
    fn mask_ignores_rects_outside_and_empty_input() {
        let mut f = solid(4, 4, [9, 9, 9, 255]);
        let before = f.bgra.clone();
        assert!(!mask_rects(&mut f, (0, 0), &[]));
        assert!(!mask_rects(&mut f, (0, 0), &[Rect { x: 100, y: 100, width: 5, height: 5 }, Rect { x: 0, y: 0, width: 0, height: 5 }]));
        assert_eq!(f.bgra, before);
    }

    #[test]
    fn mask_respects_the_frame_origin() {
        let mut f = solid(4, 4, [9, 9, 9, 255]);
        // 프레임이 화면 (100,50) 에서 시작한다.
        assert!(mask_rects(&mut f, (100, 50), &[Rect { x: 101, y: 51, width: 1, height: 1 }]));
        assert_eq!(&f.bgra[(1 * 4 + 1) * 4..(1 * 4 + 1) * 4 + 4], &[0, 0, 0, 255]);
        assert_eq!(&f.bgra[0..4], &[9, 9, 9, 255]);
    }

    #[cfg(windows)]
    #[test]
    fn a_large_attachment_is_shrunk_and_a_small_one_is_left_alone() {
        let (png, _, _) = to_png(&solid(2000, 1000, [10, 200, 30, 255]), 4096).unwrap();
        let meta = crate::image_sniff::sniff(&shrink_for_model(&png).expect("too wide")).unwrap();
        assert_eq!((meta.mime, meta.width, meta.height), ("image/jpeg", 1568, 784));
        let (small, _, _) = to_png(&solid(40, 20, [1, 2, 3, 255]), 4096).unwrap();
        assert!(shrink_for_model(&small).is_none());
    }

    #[test]
    fn the_exif_orientation_is_read_from_either_byte_order() {
        let jpeg = |tiff: &[u8]| [&[0xFF, 0xD8, 0xFF, 0xE1, 0, 40][..], b"Exif\0\0", tiff].concat();
        let little = jpeg(&[b'I', b'I', 42, 0, 8, 0, 0, 0, 1, 0, 0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0]);
        let big = jpeg(&[b'M', b'M', 0, 42, 0, 0, 0, 8, 0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 8, 0, 0]);
        assert_eq!((exif_orientation(&little), exif_orientation(&big)), (6, 8));
        assert_eq!(exif_orientation(&jpeg(b"II")), 0);
        assert_eq!(exif_orientation(b"\x89PNG"), 0);
    }
}

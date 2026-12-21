//! 이미지 바이트 검사 — MCP 도구가 돌려준 `image` 블록을 모델에 싣기 전에 형식·크기를 확인한다 (plan_skydive P4-3).
//!
//! 서버가 적은 `mimeType` 은 믿지 않는다. 머리 바이트로 png·jpeg 만 가려내고, 헤더에서 가로·세로를 읽는다.
//! 디코더가 아니다 — 화소를 읽지 않으므로 거대한 이미지를 받아도 메모리는 base64 길이만큼만 쓴다.
use base64::Engine as _;

/// 검사를 통과한 이미지의 형식과 크기.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageMeta {
    pub mime: &'static str,
    pub width: u32,
    pub height: u32,
}

impl ImageMeta {
    /// 결과 JSON 에 적는 짧은 이름(`png`·`jpeg`).
    pub fn format(&self) -> &'static str {
        if self.mime == "image/png" {
            "png"
        } else {
            "jpeg"
        }
    }
}

/// 한 이미지·한 결과에 대한 상한.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageLimits {
    /// 디코드한 바이트 상한.
    pub max_bytes: usize,
    /// 긴 변 상한(픽셀).
    pub max_edge: u32,
    /// 가로×세로 상한.
    pub max_pixels: u64,
    /// 한 도구 결과에서 받는 이미지 장수.
    pub max_per_result: usize,
}

impl Default for ImageLimits {
    fn default() -> Self {
        ImageLimits { max_bytes: 6 * 1024 * 1024, max_edge: 4096, max_pixels: 16_000_000, max_per_result: 4 }
    }
}

/// 이미지를 받지 않은 이유 — 모델에게 보이는 `omitted` 문구에 쓴다(영어).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reject {
    NotBase64,
    TooLarge { bytes: usize, limit: usize },
    UnsupportedFormat,
    BadHeader,
    TooBig { width: u32, height: u32 },
}

impl Reject {
    pub fn describe(&self) -> String {
        match self {
            Reject::NotBase64 => "not valid base64".into(),
            Reject::TooLarge { bytes, limit } => {
                format!("{:.1} MiB exceeds the {} MiB limit", *bytes as f64 / 1_048_576.0, limit / 1_048_576)
            }
            Reject::UnsupportedFormat => "unsupported format; only png and jpeg are passed".into(),
            Reject::BadHeader => "unreadable image header".into(),
            Reject::TooBig { width, height } => format!("{width}x{height} exceeds the size limit"),
        }
    }
}

const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
/// JPEG 마커를 훑는 횟수 상한 — 뒤틀린 파일에서 끝없이 돌지 않는다.
const MAX_JPEG_SEGMENTS: usize = 256;

/// 머리 바이트로 형식을 정하고 크기를 읽는다. 모르는 형식·잘린 헤더·0 크기는 `None`.
pub fn sniff(bytes: &[u8]) -> Option<ImageMeta> {
    sniff_checked(bytes).ok()
}

fn sniff_checked(bytes: &[u8]) -> Result<ImageMeta, Reject> {
    if bytes.starts_with(&PNG_SIGNATURE) {
        return png_meta(bytes).ok_or(Reject::BadHeader);
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return jpeg_meta(bytes).ok_or(Reject::BadHeader);
    }
    Err(Reject::UnsupportedFormat)
}

/// PNG: 시그니처 8바이트 뒤 첫 청크가 `IHDR`(가로·세로 4바이트씩).
fn png_meta(bytes: &[u8]) -> Option<ImageMeta> {
    if bytes.len() < 24 || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    (width > 0 && height > 0).then_some(ImageMeta { mime: "image/png", width, height })
}

/// JPEG: 마커를 순서대로 훑어 `SOF0..SOF15`(`C4`·`C8`·`CC` 제외)의 높이·너비를 읽는다.
/// 세그먼트 길이로 건너뛰므로 `APPn`(EXIF 섬네일 등) 안의 `FF C0` 를 SOF 로 오인하지 않는다.
fn jpeg_meta(bytes: &[u8]) -> Option<ImageMeta> {
    let mut at = 2usize;
    for _ in 0..MAX_JPEG_SEGMENTS {
        // 마커 앞의 채움 바이트(FF)를 건너뛴다.
        while bytes.get(at) == Some(&0xFF) && bytes.get(at + 1) == Some(&0xFF) {
            at += 1;
        }
        if *bytes.get(at)? != 0xFF {
            return None;
        }
        let marker = *bytes.get(at + 1)?;
        at += 2;
        match marker {
            // 길이가 없는 마커.
            0x01 | 0xD0..=0xD7 => continue,
            // 이미지 데이터 시작·끝인데 SOF 를 못 봤다 — 읽을 수 없다.
            0xD8 | 0xD9 | 0xDA => return None,
            _ => {}
        }
        let len = u16::from_be_bytes([*bytes.get(at)?, *bytes.get(at + 1)?]) as usize;
        if len < 2 {
            return None;
        }
        if matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            // 길이(2) 정밀도(1) 높이(2) 너비(2).
            if len < 8 {
                return None;
            }
            let height = u16::from_be_bytes([*bytes.get(at + 3)?, *bytes.get(at + 4)?]) as u32;
            let width = u16::from_be_bytes([*bytes.get(at + 5)?, *bytes.get(at + 6)?]) as u32;
            return (width > 0 && height > 0).then_some(ImageMeta { mime: "image/jpeg", width, height });
        }
        at += len;
    }
    None
}

/// base64 문자열을 검사한다. 통과하면 (형식·크기, 공백을 뗀 base64, 디코드한 바이트 수)를 돌려준다.
///
/// 길이로 상한을 **디코드 전에** 본다 — 거대한 문자열을 풀어 메모리를 쓰지 않는다.
pub fn accept(b64: &str, limits: &ImageLimits) -> Result<(ImageMeta, String, usize), Reject> {
    let compact: String = if b64.bytes().any(|b| b.is_ascii_whitespace()) {
        b64.chars().filter(|c| !c.is_ascii_whitespace()).collect()
    } else {
        b64.to_string()
    };
    // 디코드 결과는 base64 길이의 3/4 를 넘지 않는다(패딩 때문에 최대 2바이트 덜 나온다).
    let approx = compact.len() / 4 * 3;
    if approx > limits.max_bytes + 3 {
        return Err(Reject::TooLarge { bytes: approx, limit: limits.max_bytes });
    }
    let bytes = base64::engine::general_purpose::STANDARD.decode(compact.as_bytes()).map_err(|_| Reject::NotBase64)?;
    if bytes.len() > limits.max_bytes {
        return Err(Reject::TooLarge { bytes: bytes.len(), limit: limits.max_bytes });
    }
    let meta = sniff_checked(&bytes)?;
    let pixels = u64::from(meta.width) * u64::from(meta.height);
    if meta.width.max(meta.height) > limits.max_edge || pixels > limits.max_pixels {
        return Err(Reject::TooBig { width: meta.width, height: meta.height });
    }
    Ok((meta, compact, bytes.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 시그니처 + IHDR 만 있는 PNG 머리(검사는 헤더만 본다).
    fn png_head(w: u32, h: u32) -> Vec<u8> {
        let mut v = PNG_SIGNATURE.to_vec();
        v.extend_from_slice(&13u32.to_be_bytes());
        v.extend_from_slice(b"IHDR");
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&[8, 2, 0, 0, 0]);
        v
    }

    fn jpeg_with(segments: &[(u8, Vec<u8>)], sof: Option<(u16, u16)>) -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8];
        for (marker, body) in segments {
            v.extend_from_slice(&[0xFF, *marker]);
            v.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
            v.extend_from_slice(body);
        }
        if let Some((w, h)) = sof {
            v.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08]);
            v.extend_from_slice(&h.to_be_bytes());
            v.extend_from_slice(&w.to_be_bytes());
            v.extend_from_slice(&[0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01]);
        }
        v
    }

    fn b64(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    #[test]
    fn sniff_reads_png_dimensions() {
        assert_eq!(sniff(&png_head(812, 600)), Some(ImageMeta { mime: "image/png", width: 812, height: 600 }));
        assert_eq!(sniff(&png_head(1, 1)).unwrap().format(), "png");
    }

    #[test]
    fn sniff_reads_jpeg_sof_after_app_segments() {
        // EXIF(APP1) 안에 `FF C0` 바이트가 있어도 진짜 SOF 의 크기를 읽는다.
        let fake_sof_inside_exif = vec![b'E', b'x', b'i', b'f', 0, 0, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x10, 0x00, 0x10];
        let jpeg = jpeg_with(&[(0xE1, fake_sof_inside_exif), (0xDB, vec![0u8; 65])], Some((640, 480)));
        assert_eq!(sniff(&jpeg), Some(ImageMeta { mime: "image/jpeg", width: 640, height: 480 }));
        assert_eq!(sniff(&jpeg).unwrap().format(), "jpeg");
    }

    #[test]
    fn sniff_skips_dht_and_dac_lookalikes() {
        // C4(DHT)·CC(DAC)·C8(JPG)는 SOF 가 아니다 — 그 뒤의 진짜 SOF2(진행형)를 읽는다.
        let mut v = jpeg_with(&[(0xC4, vec![0u8; 20]), (0xCC, vec![0u8; 4])], None);
        v.extend_from_slice(&[0xFF, 0xC2, 0x00, 0x11, 0x08, 0x01, 0x00, 0x02, 0x00]);
        v.extend_from_slice(&[0u8; 12]);
        assert_eq!(sniff(&v), Some(ImageMeta { mime: "image/jpeg", width: 512, height: 256 }));
    }

    #[test]
    fn sniff_rejects_gif_webp_svg_and_garbage() {
        assert_eq!(sniff(b"GIF89a\x01\x00\x01\x00"), None);
        assert_eq!(sniff(b"RIFF\x24\x00\x00\x00WEBPVP8 "), None);
        assert_eq!(sniff(b"<svg xmlns='http://www.w3.org/2000/svg' width='1' height='1'/>"), None);
        assert_eq!(sniff(b"hello"), None);
        assert_eq!(sniff(&[]), None);
    }

    #[test]
    fn sniff_rejects_truncated_headers_without_panic() {
        let png = png_head(10, 10);
        let jpeg = jpeg_with(&[(0xE0, vec![0u8; 14])], Some((10, 10)));
        for len in 0..png.len() {
            let _ = sniff(&png[..len]);
        }
        for len in 0..jpeg.len() {
            let _ = sniff(&jpeg[..len]);
        }
        assert!(sniff(&png[..20]).is_none());
        assert!(sniff(&jpeg[..jpeg.len() - 12]).is_none());
    }

    #[test]
    fn sniff_rejects_zero_dimensions_and_runaway_segments() {
        assert_eq!(sniff(&png_head(0, 10)), None);
        assert_eq!(sniff(&png_head(10, 0)), None);
        assert_eq!(sniff(&jpeg_with(&[], Some((0, 5)))), None);
        // SOF 없이 길이가 짧은 세그먼트만 끝없이 이어지는 파일.
        let mut v = vec![0xFF, 0xD8];
        for _ in 0..1000 {
            v.extend_from_slice(&[0xFF, 0xFE, 0x00, 0x02]);
        }
        assert_eq!(sniff(&v), None);
    }

    #[test]
    fn accept_checks_length_before_decoding() {
        let limits = ImageLimits { max_bytes: 1024, ..Default::default() };
        // 디코드하면 실패할 쓰레기라도 길이 초과가 먼저 보고된다.
        let huge = "!".repeat(4 * 1024 * 1024);
        assert!(matches!(accept(&huge, &limits), Err(Reject::TooLarge { .. })));
    }

    #[test]
    fn accept_rejects_bad_base64_and_pixel_bombs() {
        let limits = ImageLimits::default();
        assert_eq!(accept("not base64 !!!", &limits), Err(Reject::NotBase64));
        // 가로세로가 u32 최대여도 곱이 넘치지 않고 TooBig.
        let bomb = b64(&png_head(u32::MAX, u32::MAX));
        assert_eq!(accept(&bomb, &limits), Err(Reject::TooBig { width: u32::MAX, height: u32::MAX }));
        // 긴 변 한도.
        let tall = b64(&png_head(1000, 5000));
        assert!(matches!(accept(&tall, &limits), Err(Reject::TooBig { .. })));
        // 화소 한도(변은 한도 안).
        let wide = b64(&png_head(4096, 4096));
        assert!(matches!(accept(&wide, &limits), Err(Reject::TooBig { .. })), "16.7 MP > 16 MP");
        assert_eq!(accept(&b64(b"GIF89a....."), &limits), Err(Reject::UnsupportedFormat));
    }

    #[test]
    fn accept_strips_whitespace_in_base64() {
        let png = png_head(30, 20);
        let spaced: String = b64(&png).as_bytes().chunks(8).map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join("\r\n");
        let (meta, clean, n) = accept(&spaced, &ImageLimits::default()).unwrap();
        assert_eq!((meta.width, meta.height, n), (30, 20, png.len()));
        assert!(!clean.contains('\n') && !clean.contains('\r'));
    }

    #[test]
    fn sniff_ignores_the_claimed_mime() {
        // `accept` 는 바이트만 받는다 — 서버가 적은 mimeType 이 들어갈 자리가 없다.
        let jpeg_bytes = jpeg_with(&[], Some((8, 8)));
        let (meta, _, _) = accept(&b64(&jpeg_bytes), &ImageLimits::default()).unwrap();
        assert_eq!(meta.mime, "image/jpeg");
    }

    #[test]
    fn reject_messages_are_readable() {
        assert!(Reject::TooLarge { bytes: 8 * 1_048_576 + 200_000, limit: 6 * 1_048_576 }.describe().contains("8.2 MiB exceeds the 6 MiB"));
        assert!(Reject::UnsupportedFormat.describe().contains("png and jpeg"));
    }
}

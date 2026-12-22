//! OS 명령 실행(시간 제한)과 그 출력 해석, 키 번호 변환. 순수 부분은 어느 OS 에서나 시험한다.
use crate::desktop::driver::{DesktopError, Frame, Integrity, Rect};
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(5);
/// 화면 한 장보다 넉넉한 출력 상한.
const MAX_OUTPUT: u64 = 256 * 1024 * 1024;

/// 고정 경로의 프로그램만 — `PATH` 를 바꿔 다른 것을 끼워 넣을 수 없게.
pub fn find(program: &str) -> Result<std::path::PathBuf, DesktopError> {
    ["/usr/bin", "/bin", "/usr/local/bin"]
        .iter()
        .map(|dir| std::path::Path::new(dir).join(program))
        .find(|p| p.is_file())
        .ok_or_else(|| DesktopError::Os(format!("`{program}` is not installed")))
}

/// 셸 없이 실행해 표준 출력을 읽는다. 5초를 넘기면 끝내고 오류.
pub fn run(program: &str, args: &[&str]) -> Result<Vec<u8>, DesktopError> {
    let fail = |why: String| DesktopError::Os(format!("`{program}` {why}"));
    let mut child = Command::new(find(program)?)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| fail(format!("could not start: {e}")))?;
    let out = child.stdout.take().ok_or_else(|| fail("has no output".into()))?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        out.take(MAX_OUTPUT).read_to_end(&mut bytes).map(|_| bytes)
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < TIMEOUT => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(fail("did not finish in time".into()));
            }
        }
    };
    let bytes = reader.join().ok().and_then(Result::ok).ok_or_else(|| fail("output could not be read".into()))?;
    status.success().then_some(bytes).ok_or_else(|| fail(format!("failed ({status})")))
}

pub fn text(program: &str, args: &[&str]) -> Result<String, DesktopError> {
    run(program, args).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// 호스트가 넘긴 프로세스 id(호스트 창도 자기 창이다).
fn host_pids() -> Vec<u32> {
    std::env::var(crate::desktop::HOST_PID_ENV)
        .map(|v| v.split(',').filter_map(|p| p.trim().parse().ok()).collect())
        .unwrap_or_default()
}

/// Connect Code 창인가 — 이 프로세스·호스트, 또는 다른 인스턴스. `exe` 는 잘린 이름(15자)이어도 된다.
pub fn is_own(pid: u32, exe: &str) -> bool {
    let exe = exe.to_ascii_lowercase();
    pid == std::process::id()
        || host_pids().contains(&pid)
        || ["connect-desktop", "connect-engine", "connect-harness", "connect code"].iter().any(|own| exe.starts_with(own))
}

/// 다른 사용자(관리자)의 프로세스면 `Higher` — 신호를 보낼 수 있는지만 묻는다(`kill` 0번).
#[cfg(unix)]
pub fn integrity_of(pid: u32) -> Integrity {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    let Ok(pid) = i32::try_from(pid) else { return Integrity::Unknown };
    if pid <= 0 {
        return Integrity::Unknown;
    }
    // SAFETY: 신호 0 은 아무것도 보내지 않고 권한만 확인한다.
    if unsafe { kill(pid, 0) } == 0 {
        Integrity::Same
    } else if std::io::Error::last_os_error().kind() == std::io::ErrorKind::PermissionDenied {
        Integrity::Higher
    } else {
        Integrity::Unknown
    }
}

#[cfg(not(unix))]
pub fn integrity_of(_pid: u32) -> Integrity {
    Integrity::Unknown
}

/// 프레임에서 `region`(화면 좌표, `origin` 은 프레임 왼쪽 위)만.
pub fn crop(frame: Frame, origin: Rect, region: Option<Rect>) -> Result<Frame, DesktopError> {
    let Some(r) = region else { return Ok(frame) };
    let x0 = (r.x - origin.x).clamp(0, frame.width as i32);
    let y0 = (r.y - origin.y).clamp(0, frame.height as i32);
    let x1 = (r.x + r.width - origin.x).clamp(0, frame.width as i32);
    let y1 = (r.y + r.height - origin.y).clamp(0, frame.height as i32);
    if x1 <= x0 || y1 <= y0 {
        return Err(DesktopError::CaptureUnavailable("the requested region is outside the display".into()));
    }
    let mut bgra = Vec::with_capacity(((x1 - x0) * (y1 - y0) * 4) as usize);
    for y in y0..y1 {
        let row = y as usize * frame.width as usize;
        bgra.extend_from_slice(&frame.bgra[(row + x0 as usize) * 4..(row + x1 as usize) * 4]);
    }
    Ok(Frame { width: (x1 - x0) as u32, height: (y1 - y0) as u32, bgra })
}

/// `xwd -root` 의 출력(32·24비트 TrueColor, 빨강이 상위 바이트). 그 밖의 형식은 `None`.
pub fn parse_xwd(bytes: &[u8]) -> Option<Frame> {
    let word = |i: usize, big: bool| -> Option<u32> {
        let b: [u8; 4] = bytes.get(i * 4..i * 4 + 4)?.try_into().ok()?;
        Some(if big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) })
    };
    let big = word(1, true)? == 7;
    let field = |i| word(i, big);
    if field(1)? != 7 {
        return None;
    }
    let (header, width, height) = (field(0)? as usize, field(4)? as usize, field(5)? as usize);
    let (lsb, bpp, stride) = (field(7)? == 0, field(11)? as usize, field(12)? as usize);
    let (red, colors) = (field(14)?, field(19)? as usize);
    if !matches!(bpp, 24 | 32) || red != 0x00FF_0000 || width == 0 || height == 0 || width > 16384 || height > 16384 {
        return None;
    }
    let pixel = bpp / 8;
    let data = bytes.get(header.checked_add(colors.checked_mul(12)?)?..)?;
    if stride < width * pixel || data.len() < stride * height {
        return None;
    }
    let mut bgra = Vec::with_capacity(width * height * 4);
    for row in data.chunks_exact(stride).take(height) {
        for p in row.chunks_exact(pixel).take(width) {
            // LSB: B G R (X), MSB: (X) R G B.
            let (b, g, r) = if lsb { (p[0], p[1], p[2]) } else { (p[pixel - 1], p[pixel - 2], p[pixel - 3]) };
            bgra.extend_from_slice(&[b, g, r, 255]);
        }
    }
    Some(Frame { width: width as u32, height: height as u32, bgra })
}

/// `grim -t ppm` 의 출력(P6, 8비트).
pub fn parse_ppm(bytes: &[u8]) -> Option<Frame> {
    let mut at = 0;
    let mut token = || -> Option<&str> {
        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        let start = at;
        while bytes.get(at).is_some_and(|b| !b.is_ascii_whitespace()) {
            at += 1;
        }
        std::str::from_utf8(bytes.get(start..at)?).ok().filter(|t| !t.is_empty())
    };
    if token()? != "P6" {
        return None;
    }
    let (width, height): (usize, usize) = (token()?.parse().ok()?, token()?.parse().ok()?);
    if token()? != "255" || width == 0 || height == 0 || width > 16384 || height > 16384 {
        return None;
    }
    let data = bytes.get(at + 1..at + 1 + width * height * 3)?;
    let mut bgra = Vec::with_capacity(width * height * 4);
    for p in data.chunks_exact(3) {
        bgra.extend_from_slice(&[p[2], p[1], p[0], 255]);
    }
    Some(Frame { width: width as u32, height: height as u32, bgra })
}

/// Windows 가상 키 → X keysym 이름.
pub fn keysym(vk: u16) -> Option<String> {
    let name = match vk {
        0x10 => "shift",
        0x11 => "ctrl",
        0x12 => "alt",
        0x5B => "super",
        0x0D => "Return",
        0x09 => "Tab",
        0x20 => "space",
        0x1B => "Escape",
        0x08 => "BackSpace",
        0x2E => "Delete",
        0x24 => "Home",
        0x23 => "End",
        0x21 => "Prior",
        0x22 => "Next",
        0x25 => "Left",
        0x26 => "Up",
        0x27 => "Right",
        0x28 => "Down",
        0xBD => "minus",
        0xBB => "equal",
        0xBC => "comma",
        0xBE => "period",
        0xBF => "slash",
        0xDB => "bracketleft",
        0xDD => "bracketright",
        0x30..=0x39 | 0x41..=0x5A => return Some((vk as u8 as char).to_ascii_lowercase().to_string()),
        _ => return None,
    };
    Some(name.to_string())
}

/// Windows 가상 키 → macOS 키 번호(US 배열). macOS 의 `primary` 는 `contract` 에서 Command(0x5B)가 된다.
pub fn mac_keycode(vk: u16) -> Option<u16> {
    const LETTERS: [u16; 26] = [0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16, 6];
    const DIGITS: [u16; 10] = [29, 18, 19, 20, 21, 23, 22, 26, 28, 25];
    Some(match vk {
        0x41..=0x5A => LETTERS[usize::from(vk - 0x41)],
        0x30..=0x39 => DIGITS[usize::from(vk - 0x30)],
        0x10 => 56,
        0x11 => 59,
        0x5B => 55,
        0x12 => 58,
        0x0D => 36,
        0x09 => 48,
        0x20 => 49,
        0x1B => 53,
        0x08 => 51,
        0x2E => 117,
        0x24 => 115,
        0x23 => 119,
        0x21 => 116,
        0x22 => 121,
        0x25 => 123,
        0x26 => 126,
        0x27 => 124,
        0x28 => 125,
        0xBD => 27,
        0xBB => 24,
        0xBC => 43,
        0xBE => 47,
        0xBF => 44,
        0xDB => 33,
        0xDD => 30,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xwd(lsb: bool, pixels: &[[u8; 4]]) -> Vec<u8> {
        let mut fields = [0u32; 25];
        fields[0] = 101; // 헤더 100바이트 + 창 이름 1바이트
        fields[1] = 7;
        fields[4] = pixels.len() as u32;
        fields[5] = 1;
        fields[7] = u32::from(!lsb);
        fields[11] = 32;
        fields[12] = pixels.len() as u32 * 4;
        fields[14] = 0x00FF_0000;
        fields[19] = 1;
        let mut out: Vec<u8> = fields.iter().flat_map(|v| v.to_be_bytes()).collect();
        out.push(0);
        out.extend([0u8; 12]); // 색 표 1칸
        out.extend(pixels.iter().flatten());
        out
    }

    #[test]
    fn xwd_and_ppm_become_bgra() {
        let frame = parse_xwd(&xwd(true, &[[1, 2, 3, 0], [4, 5, 6, 0]])).unwrap();
        assert_eq!((frame.width, frame.height, frame.bgra), (2, 1, vec![1, 2, 3, 255, 4, 5, 6, 255]));
        assert_eq!(parse_xwd(&xwd(false, &[[0, 3, 2, 1]])).unwrap().bgra, vec![1, 2, 3, 255]);
        assert!(parse_xwd(b"short").is_none() && parse_xwd(&xwd(true, &[[0; 4]])[..110]).is_none());
        let ppm = [b"P6\n2 1\n255\n".as_slice(), &[3, 2, 1, 6, 5, 4]].concat();
        assert_eq!(parse_ppm(&ppm).unwrap().bgra, vec![1, 2, 3, 255, 4, 5, 6, 255]);
        assert!(parse_ppm(b"P6\n9 9\n255\nx").is_none() && parse_ppm(b"P3\n1 1\n255\n").is_none());
    }

    #[test]
    fn crop_uses_screen_coordinates_and_rejects_outside() {
        let frame = Frame { width: 2, height: 2, bgra: (0..16).collect() };
        let origin = Rect { x: 10, y: 10, width: 2, height: 2 };
        let part = crop(frame.clone(), origin, Some(Rect { x: 11, y: 11, width: 5, height: 5 })).unwrap();
        assert_eq!(part.bgra, vec![12, 13, 14, 15]);
        assert!(crop(frame, origin, Some(Rect { x: 0, y: 0, width: 1, height: 1 })).is_err());
    }

    #[test]
    fn every_contract_key_has_a_name_on_both_systems() {
        let all = "ctrl+shift+alt+meta+enter+tab+space+escape+backspace+delete+home+end+pageup+pagedown+left+up+right+down+-+=+,+.+/+[+]+a+z+0+9";
        for key in crate::desktop::contract::chord_keys(all).expect("chord") {
            assert!(keysym(key.vk).is_some() && mac_keycode(key.vk).is_some(), "{:#x}", key.vk);
        }
        assert_eq!(keysym(0x41).as_deref(), Some("a"));
    }
}

//! WIC 로 화면을 JPEG 로 바꾸고(P4-10), 첨부 이미지를 읽는다(plan2 P2-25). 메모리 안에서만 — 파일을 만들지 않는다.
use windows::core::{Interface, PWSTR};
use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat32bppBGRA,
    IWICBitmapFrameEncode, IWICBitmapSource, IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapEncoderNoCache,
    WICBitmapPaletteTypeCustom, WICBitmapTransformRotate180, WICBitmapTransformRotate270, WICBitmapTransformRotate90,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::StructuredStorage::{CreateStreamOnHGlobal, IPropertyBag2, PROPBAG2};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, STREAM_SEEK_SET,
};
use windows::Win32::System::Variant::VARIANT;

/// 빈틈없는 RGB 를 JPEG 로. `quality` 는 0.0~1.0.
pub fn jpeg(width: u32, height: u32, rgb: &[u8], quality: f32) -> windows::core::Result<Vec<u8>> {
    // 이 스레드가 이미 다른 방식으로 COM 을 열었으면 그대로 쓴다.
    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let encoded = unsafe { encode(width, height, rgb, quality) };
    if initialized {
        unsafe { CoUninitialize() };
    }
    encoded
}

/// 이미지 파일 바이트를 BGRA 로 — 투명한 곳은 흰 바탕에 얹는다(JPEG 에는 알파가 없다).
/// `index` 는 여러 장을 담은 파일의 순번, `turns` 는 시계 방향 90° 회전 횟수. 화소 한도를 넘으면 `None`(압축 폭탄).
pub fn decode(bytes: &[u8], index: u32, turns: u8) -> Option<(u32, u32, Vec<u8>)> {
    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let decoded = unsafe { decode_pixels(bytes, index, turns) };
    if initialized {
        unsafe { CoUninitialize() };
    }
    decoded.ok().flatten()
}

/// 첫 장의 가로·세로 — 화소는 풀지 않는다.
pub fn size(bytes: &[u8]) -> Option<(u32, u32)> {
    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let size = unsafe { frame_size(bytes) };
    if initialized {
        unsafe { CoUninitialize() };
    }
    size.ok()
}

/// # Safety
/// COM 이 열린 스레드에서 부른다.
unsafe fn frame_size(bytes: &[u8]) -> windows::core::Result<(u32, u32)> {
    let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
    let stream = factory.CreateStream()?;
    stream.InitializeFromMemory(bytes)?;
    let decoder = factory.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
    let (mut width, mut height) = (0u32, 0u32);
    decoder.GetFrame(0)?.GetSize(&mut width, &mut height)?;
    Ok((width, height))
}

/// # Safety
/// COM 이 열린 스레드에서 부른다.
unsafe fn decode_pixels(bytes: &[u8], index: u32, turns: u8) -> windows::core::Result<Option<(u32, u32, Vec<u8>)>> {
    let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
    let stream = factory.CreateStream()?;
    stream.InitializeFromMemory(bytes)?;
    let decoder = factory.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
    let frame = decoder.GetFrame(index)?;
    let (mut width, mut height) = (0u32, 0u32);
    frame.GetSize(&mut width, &mut height)?;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > crate::desktop::scale::MAX_PIXELS {
        return Ok(None);
    }
    let converter = factory.CreateFormatConverter()?;
    converter.Initialize(&frame, &GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
    let mut source: IWICBitmapSource = converter.cast()?;
    if turns % 4 != 0 {
        let rotator = factory.CreateBitmapFlipRotator()?;
        let turn = [WICBitmapTransformRotate90, WICBitmapTransformRotate180, WICBitmapTransformRotate270][usize::from(turns % 4 - 1)];
        rotator.Initialize(&source, turn)?;
        source = rotator.cast()?;
        source.GetSize(&mut width, &mut height)?;
    }
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    source.CopyPixels(std::ptr::null(), width * 4, &mut pixels)?;
    // 32비트 BMP 는 네 번째 바이트를 비워 두는 프로그램이 많다 — 전부 0 이면 투명이 아니라 불투명이다.
    if bytes.starts_with(b"BM") && pixels.chunks_exact(4).all(|px| px[3] == 0) {
        pixels.chunks_exact_mut(4).for_each(|px| px[3] = 255);
    }
    for px in pixels.chunks_exact_mut(4) {
        let alpha = u32::from(px[3]);
        if alpha < 255 {
            for channel in &mut px[..3] {
                *channel = ((u32::from(*channel) * alpha + 255 * (255 - alpha)) / 255) as u8;
            }
            px[3] = 255;
        }
    }
    Ok(Some((width, height, pixels)))
}

/// # Safety
/// COM 이 열린 스레드에서 부른다.
unsafe fn encode(width: u32, height: u32, rgb: &[u8], quality: f32) -> windows::core::Result<Vec<u8>> {
    let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
    let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
    let encoder = factory.CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())?;
    encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
    let mut frame: Option<IWICBitmapFrameEncode> = None;
    let mut options: Option<IPropertyBag2> = None;
    encoder.CreateNewFrame(&mut frame, &mut options)?;
    let (Some(frame), Some(options)) = (frame, options) else {
        return Err(windows::core::Error::from(windows::Win32::Foundation::E_FAIL));
    };
    let mut name: Vec<u16> = "ImageQuality\0".encode_utf16().collect();
    let property = PROPBAG2 { pstrName: PWSTR(name.as_mut_ptr()), ..Default::default() };
    options.Write(1, &property, &VARIANT::from(quality))?;
    frame.Initialize(&options)?;
    frame.SetSize(width, height)?;
    let mut format = GUID_WICPixelFormat24bppBGR;
    frame.SetPixelFormat(&mut format)?;
    if format != GUID_WICPixelFormat24bppBGR {
        return Err(windows::core::Error::from(windows::Win32::Foundation::E_FAIL));
    }
    // 행은 4바이트 정렬, 채널은 BGR.
    let stride = (width as usize * 3).div_ceil(4) * 4;
    let mut pixels = vec![0u8; stride * height as usize];
    for (row, source) in pixels.chunks_exact_mut(stride).zip(rgb.chunks_exact(width as usize * 3)) {
        for (to, from) in row.chunks_exact_mut(3).zip(source.chunks_exact(3)) {
            to.copy_from_slice(&[from[2], from[1], from[0]]);
        }
    }
    frame.WritePixels(height, stride as u32, &pixels)?;
    frame.Commit()?;
    encoder.Commit()?;
    let mut size = 0u64;
    stream.Seek(0, windows::Win32::System::Com::STREAM_SEEK_CUR, Some(&mut size))?;
    stream.Seek(0, STREAM_SEEK_SET, None)?;
    let mut bytes = vec![0u8; size as usize];
    let mut read = 0u32;
    stream.Read(bytes.as_mut_ptr().cast(), bytes.len() as u32, Some(&mut read)).ok()?;
    bytes.truncate(read as usize);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    #[test]
    fn jpeg_has_its_signature_and_is_smaller_than_the_pixels() {
        // 폭 5 — 행 정렬이 필요한 크기.
        let rgb = [200u8, 90, 40].repeat(5 * 64);
        let bytes = super::jpeg(5, 64, &rgb, 0.75).expect("WIC");
        assert_eq!(&bytes[..2], &[0xFF, 0xD8]);
        assert_eq!(&bytes[bytes.len() - 2..], &[0xFF, 0xD9]);
        assert!(bytes.len() < rgb.len() * 2);
    }
}

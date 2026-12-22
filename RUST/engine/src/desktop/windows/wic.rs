//! WIC 로 화면을 JPEG 로 바꾼다(P4-10). 메모리 안에서만 — 파일을 만들지 않는다.
use windows::core::PWSTR;
use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR, IWICBitmapFrameEncode,
    IWICImagingFactory, WICBitmapEncoderNoCache,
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

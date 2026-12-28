//! Windows.Graphics.Capture 로 모니터 전체를 읽는다(P4-10). 안 되면 `None` — 부르는 쪽이 GDI 로 읽는다.
//!
//! COM·D3D 객체는 전용 스레드 하나만 만진다. 세션을 여는 데는 수백 ms 가 걸려, 준비되기 전의 요청은 바로
//! `None`(GDI 로 읽힘)이고 여는 일은 그 스레드에서 이어진다. [`close`](실행이 끝남)가 오거나 30초 동안 요청이
//! 없으면 닫는다(Windows 의 노란 캡처 테두리도 함께 사라진다). 프레임은 메모리에만 있다.
use crate::desktop::driver::{Frame, Rect};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Graphics::Capture::{Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HMODULE, POINT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONULL};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;

/// 이만큼 요청이 없으면 세션을 닫는다.
const IDLE: Duration = Duration::from_secs(30);
/// 준비된 세션은 수 ms 에 답한다 — 이보다 늦으면 여는 중이거나 멈춘 것이다.
const REPLY: Duration = Duration::from_millis(100);
/// 이보다 오래 새 프레임이 없으면 마지막 것을 믿지 않는다 — 화면이 잠기면 프레임이 끊기는데 GDI 는 그것을 안다.
const STALE: Duration = Duration::from_secs(2);
/// 새 세션의 첫 프레임을 기다리는 한도.
const FIRST_FRAME: Duration = Duration::from_millis(500);
/// 세션이 열린 동안 이 간격으로 풀을 비운다 — 풀이 차면 새 프레임이 버려져 옛 화면이 "지금"으로 남는다(plan/47 D-01).
const DRAIN: Duration = Duration::from_millis(15);

enum Request {
    Capture(Rect, SyncSender<Option<Frame>>),
    Close,
}

static WORKER: OnceLock<Option<Sender<Request>>> = OnceLock::new();

fn worker() -> Option<&'static Sender<Request>> {
    WORKER.get_or_init(|| {
        let (tx, rx) = channel();
        std::thread::Builder::new().name("desktop-wgc".into()).spawn(move || serve(rx)).ok()?;
        Some(tx)
    })
    .as_ref()
}

/// 모니터 `rect`(물리 픽셀) 전체. 쓸 수 없거나 늦으면 `None`.
pub fn capture(rect: Rect) -> Option<Frame> {
    let (reply, answer) = sync_channel(1);
    worker()?.send(Request::Capture(rect, reply)).ok()?;
    answer.recv_timeout(REPLY).ok().flatten()
}

/// 세션을 바로 닫는다 — 화면 제어가 끝났거나 비상 정지. 쓴 적이 없으면 스레드를 만들지 않는다.
pub fn close() {
    if let Some(Some(tx)) = WORKER.get() {
        let _ = tx.send(Request::Close);
    }
}

fn serve(rx: Receiver<Request>) {
    if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
        return;
    }
    let mut stream: Option<Stream> = None;
    let mut asked = Instant::now();
    loop {
        let request = if let Some(open) = stream.as_mut() {
            match rx.recv_timeout(DRAIN) {
                Ok(request) => request,
                Err(RecvTimeoutError::Timeout) => {
                    if asked.elapsed() >= IDLE {
                        stream = None;
                    } else {
                        open.drain();
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(request) => request,
                Err(_) => break,
            }
        };
        if matches!(request, Request::Capture(..)) {
            asked = Instant::now();
        }
        match request {
            Request::Close => stream = None,
            Request::Capture(rect, reply) => match stream.as_mut().filter(|s| s.rect == rect) {
                Some(ready) => match ready.latest() {
                    Ok(frame) => {
                        let _ = reply.send(frame);
                    }
                    // 읽지 못하면 세션을 버린다.
                    Err(_) => {
                        stream = None;
                        let _ = reply.send(None);
                    }
                },
                None => {
                    // 이번은 GDI 가 읽게 하고 다음을 위해 연다.
                    let _ = reply.send(None);
                    stream = Stream::open(rect).ok().and_then(|mut s| s.latest().ok().flatten().map(|_| s));
                }
            },
        }
    }
}

struct Stream {
    rect: Rect,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    item: GraphicsCaptureItem,
    staging: Option<ID3D11Texture2D>,
    /// 화면이 그대로면 새 프레임이 오지 않는다 — 마지막 것을 잠깐([`STALE`]) 지금 화면으로 본다.
    last: Option<(Instant, Frame)>,
    /// 아직 읽지 않은 가장 새 프레임과 그것을 풀에서 꺼낸 때.
    pending: Option<(Instant, Direct3D11CaptureFrame)>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        if let Some((_, frame)) = self.pending.take() {
            let _ = frame.Close();
        }
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

impl Stream {
    fn open(rect: Rect) -> windows::core::Result<Stream> {
        let fail = || windows::core::Error::from(windows::Win32::Foundation::E_FAIL);
        if !GraphicsCaptureSession::IsSupported()? {
            return Err(fail());
        }
        let center = POINT { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 };
        let monitor = unsafe { MonitorFromPoint(center, MONITOR_DEFAULTTONULL) };
        if monitor.is_invalid() {
            return Err(fail());
        }
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(monitor)? };
        let size = item.Size()?;
        // 좌표계가 다르면(배율 가상화) 좌표가 어긋난다 — 쓰지 않는다.
        if (size.Width, size.Height) != (rect.width, rect.height) {
            return Err(fail());
        }
        let (mut device, mut context) = (None, None);
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        let (Some(device), Some(context)) = (device, context) else { return Err(fail()) };
        let dxgi: IDXGIDevice = device.cast()?;
        let winrt: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
        // 하나는 `pending` 이 들고 있으므로 빈 칸이 둘 남게 3.
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&winrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 3, size)?;
        let session = pool.CreateCaptureSession(&item)?;
        // GDI 와 같게 커서는 담지 않는다. 테두리 끄기는 지원하는 Windows 에서만 된다.
        session.SetIsCursorCaptureEnabled(false)?;
        let _ = session.SetIsBorderRequired(false);
        session.StartCapture()?;
        Ok(Stream { rect, device, context, pool, session, item, staging: None, last: None, pending: None })
    }

    /// 풀에 온 프레임 가운데 가장 새것만 들고 나머지는 돌려준다. 여기서는 CPU 로 읽지 않는다.
    fn drain(&mut self) {
        while let Ok(frame) = self.pool.TryGetNextFrame() {
            if let Some((_, old)) = self.pending.replace((Instant::now(), frame)) {
                let _ = old.Close();
            }
        }
    }

    /// 가장 새 프레임. 첫 프레임은 잠깐 기다린다.
    fn latest(&mut self) -> windows::core::Result<Option<Frame>> {
        let started = Instant::now();
        loop {
            self.drain();
            if let Some((at, frame)) = self.pending.take() {
                let read = self.read(&frame);
                let _ = frame.Close();
                self.last = Some((at, read?));
            }
            // 모니터가 사라지면 크기를 못 읽는다.
            self.item.Size()?;
            if self.last.is_some() || started.elapsed() >= FIRST_FRAME {
                return Ok(self.last.as_ref().filter(|(at, _)| at.elapsed() <= STALE).map(|(_, frame)| frame.clone()));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn read(&mut self, frame: &Direct3D11CaptureFrame) -> windows::core::Result<Frame> {
        let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
        let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };
        let fail = || windows::core::Error::from(windows::Win32::Foundation::E_FAIL);
        if (desc.Width, desc.Height) != (self.rect.width as u32, self.rect.height as u32) {
            return Err(fail());
        }
        if self.staging.is_none() {
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut self.staging))? };
        }
        let staging = self.staging.as_ref().ok_or_else(fail)?;
        let (width, height) = (desc.Width as usize, desc.Height as usize);
        let mut bgra = vec![0u8; width * height * 4];
        unsafe {
            self.context.CopyResource(staging, &texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            // 행 사이에 여백이 있을 수 있고 마지막 행은 여백이 없을 수 있다 — 행마다 폭만 읽는다.
            for (y, row) in bgra.chunks_exact_mut(width * 4).enumerate() {
                let source = (mapped.pData as *const u8).add(y * mapped.RowPitch as usize);
                std::ptr::copy_nonoverlapping(source, row.as_mut_ptr(), row.len());
            }
            self.context.Unmap(staging, 0);
        }
        // GDI 와 같게 알파는 불투명.
        bgra.chunks_exact_mut(4).for_each(|p| p[3] = 255);
        Ok(Frame { width: desc.Width, height: desc.Height, bgra })
    }
}

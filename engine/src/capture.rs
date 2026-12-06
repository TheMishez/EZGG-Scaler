//! Windows Graphics Capture of a single game window.
//!
//! Frames arrive on a WinRT thread-pool thread; we only flip a flag + wake the render
//! thread, which then pulls the newest frame. All D3D work stays on the render thread.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use windows::core::{IInspectable, Interface, Result};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;

type Signal = Arc<(Mutex<bool>, Condvar)>;

pub struct Capture {
    winrt_device: IDirect3DDevice,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    pool_size: SizeInt32,
    signal: Signal,
    arrived: Arc<AtomicU32>,
    format: DirectXPixelFormat,
    buffers: i32,
}

pub struct Frame {
    pub(crate) _frame: Option<Direct3D11CaptureFrame>,
    pub texture: ID3D11Texture2D,
    pub width: u32,
    pub height: u32,
    /// Screen position of the texture's top-left pixel, when known (DXGI). For WGC
    /// window capture this is the window's visible frame, looked up by the caller.
    pub origin: Option<(i32, i32)>,
}

impl Capture {
    pub fn is_supported() -> bool {
        GraphicsCaptureSession::IsSupported().unwrap_or(false)
    }

    /// `hdr` captures in FP16 scRGB; `buffers` is the frame pool size (queue target + 1).
    pub fn new(
        device: &ID3D11Device,
        hwnd: HWND,
        capture_cursor: bool,
        hdr: bool,
        buffers: i32,
    ) -> Result<Self> {
        let format = if hdr {
            DirectXPixelFormat::R16G16B16A16Float
        } else {
            DirectXPixelFormat::B8G8R8A8UIntNormalized
        };
        let buffers = buffers.clamp(1, 4);
        let dxgi: IDXGIDevice = device.cast()?;
        let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? };
        let winrt_device: IDirect3DDevice = inspectable.cast()?;

        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(hwnd)? };
        let size = item.Size()?;

        let pool =
            Direct3D11CaptureFramePool::CreateFreeThreaded(&winrt_device, format, buffers, size)?;

        let signal: Signal = Arc::new((Mutex::new(false), Condvar::new()));
        let sig = signal.clone();
        let arrived = Arc::new(AtomicU32::new(0));
        let arrived_cb = arrived.clone();
        pool.FrameArrived(
            &TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |_, _| {
                arrived_cb.fetch_add(1, Ordering::Relaxed);
                let (lock, cvar) = &*sig;
                if let Ok(mut ready) = lock.lock() {
                    *ready = true;
                    cvar.notify_one();
                }
                Ok(())
            }),
        )?;

        let session = pool.CreateCaptureSession(&item)?;
        // No yellow border (Windows 11+), cursor on/off. Older builds just ignore these.
        let _ = session.SetIsBorderRequired(false);
        let _ = session.SetIsCursorCaptureEnabled(capture_cursor);
        // Windows 11 24H2+ caps capture at ~60 FPS unless we ask for more. 1 ms = uncapped.
        let _ = session.SetMinUpdateInterval(TimeSpan { Duration: 10_000 });
        session.StartCapture()?;

        Ok(Self {
            winrt_device,
            pool,
            session,
            pool_size: size,
            signal,
            arrived,
            format,
            buffers,
        })
    }

    /// Frames the game delivered since the last call (true game FPS, including frames
    /// we skipped because a newer one was already waiting).
    pub fn take_arrived(&self) -> u32 {
        self.arrived.swap(0, Ordering::Relaxed)
    }

    /// Wait up to `timeout` for the game to deliver a new frame, then return the newest one
    /// (older queued frames are dropped to keep latency minimal).
    pub fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame>> {
        {
            let (lock, cvar) = &*self.signal;
            let mut ready = lock.lock().unwrap();
            if !*ready {
                ready = cvar.wait_timeout(ready, timeout).unwrap().0;
            }
            *ready = false;
        }

        let mut newest: Option<Direct3D11CaptureFrame> = None;
        while let Ok(f) = self.pool.TryGetNextFrame() {
            newest = Some(f);
        }
        let Some(frame) = newest else {
            return Ok(None);
        };

        let content = frame.ContentSize()?;
        if content.Width != self.pool_size.Width || content.Height != self.pool_size.Height {
            // Game window was resized: rebuild the pool at the new size.
            self.pool_size = content;
            self.pool
                .Recreate(&self.winrt_device, self.format, self.buffers, content)?;
        }

        let surface = frame.Surface()?;
        let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
        let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
        Ok(Some(Frame {
            _frame: Some(frame),
            texture,
            width: content.Width.max(0) as u32,
            height: content.Height.max(0) as u32,
            origin: None,
        }))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

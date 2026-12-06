//! DXGI Desktop Duplication capture of the monitor the game is on.
//!
//! Captures the whole monitor (so the overlay window must be excluded from capture with
//! WDA_EXCLUDEFROMCAPTURE) and the caller crops out the game's client area using the
//! frame's screen origin. Must run on a device created on the adapter that owns the output.

use windows::core::{Interface, Result};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIOutput, IDXGIOutput1, IDXGIOutput5, IDXGIOutputDuplication, IDXGIResource,
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};

use crate::capture::Frame;

pub struct DupCapture {
    device: ID3D11Device,
    output: IDXGIOutput,
    dup: Option<IDXGIOutputDuplication>,
    holding: bool,
    hdr: bool,
    origin: (i32, i32),
    size: (u32, u32),
    arrived: u32,
}

impl DupCapture {
    pub fn new(device: &ID3D11Device, output: &IDXGIOutput, hdr: bool) -> Result<Self> {
        let desc = unsafe { output.GetDesc()? };
        let r = desc.DesktopCoordinates;
        let mut cap = Self {
            device: device.clone(),
            output: output.clone(),
            dup: None,
            holding: false,
            hdr,
            origin: (r.left, r.top),
            size: ((r.right - r.left) as u32, (r.bottom - r.top) as u32),
            arrived: 0,
        };
        cap.dup = Some(cap.duplicate()?);
        Ok(cap)
    }

    fn duplicate(&self) -> Result<IDXGIOutputDuplication> {
        unsafe {
            // DuplicateOutput1 lets us ask for FP16 (HDR) frames; fall back to the
            // classic API on older systems.
            if let Ok(o5) = self.output.cast::<IDXGIOutput5>() {
                let formats = if self.hdr {
                    vec![DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM]
                } else {
                    vec![DXGI_FORMAT_B8G8R8A8_UNORM]
                };
                if let Ok(d) = o5.DuplicateOutput1(&self.device, 0, &formats) {
                    return Ok(d);
                }
            }
            let o1: IDXGIOutput1 = self.output.cast()?;
            o1.DuplicateOutput(&self.device)
        }
    }

    /// Frames with new content since the last call.
    pub fn take_arrived(&mut self) -> u32 {
        std::mem::take(&mut self.arrived)
    }

    /// Wait up to `timeout_ms` for the desktop to change. The previous frame is released
    /// here (DXGI only allows holding one), so copy what you need before calling again.
    pub fn next_frame(&mut self, timeout_ms: u32) -> Result<Option<Frame>> {
        let Some(dup) = self.dup.clone() else {
            self.dup = self.duplicate().ok();
            return Ok(None);
        };
        unsafe {
            if self.holding {
                let _ = dup.ReleaseFrame();
                self.holding = false;
            }
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource: Option<IDXGIResource> = None;
            match dup.AcquireNextFrame(timeout_ms, &mut info, &mut resource) {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                    // Mode change, UAC prompt, fullscreen switch... recreate and carry on.
                    self.dup = None;
                    return Ok(None);
                }
                Err(e) => return Err(e),
            }
            self.holding = true;
            if info.LastPresentTime == 0 {
                // Only the mouse moved; no new image.
                return Ok(None);
            }
            self.arrived += 1;
            let texture: ID3D11Texture2D = resource.unwrap().cast()?;
            Ok(Some(Frame {
                _frame: None,
                texture,
                width: self.size.0,
                height: self.size.1,
                origin: Some(self.origin),
            }))
        }
    }
}

impl Drop for DupCapture {
    fn drop(&mut self) {
        if let (Some(dup), true) = (&self.dup, self.holding) {
            unsafe {
                let _ = dup.ReleaseFrame();
            }
        }
    }
}

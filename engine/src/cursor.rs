//! Reads the current Windows cursor (shape + position) so the renderer can draw it itself,
//! scaled into the right place. Windows Graphics Capture can't be used for this because we
//! hide the real cursor while scaling, and WGC would then capture an invisible cursor.

use std::ffi::c_void;

use windows::core::Result;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11ShaderResourceView, ID3D11Texture2D, D3D11_BIND_SHADER_RESOURCE,
    D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_IMMUTABLE,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorInfo, GetIconInfo, CURSORINFO, CURSOR_SHOWING, HCURSOR, HICON, ICONINFO,
};

pub struct CursorImage {
    _tex: ID3D11Texture2D,
    pub srv: ID3D11ShaderResourceView,
    pub w: i32,
    pub h: i32,
    pub hot_x: i32,
    pub hot_y: i32,
}

#[derive(Default)]
pub struct CursorTracker {
    last: Option<isize>,
    image: Option<CursorImage>,
}

impl CursorTracker {
    /// Current cursor position (screen pixels) and image, if a cursor is showing.
    pub fn current(&mut self, device: &ID3D11Device) -> Option<(POINT, &CursorImage)> {
        let mut ci = CURSORINFO {
            cbSize: std::mem::size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        unsafe { GetCursorInfo(&mut ci).ok()? };
        if ci.flags.0 & CURSOR_SHOWING.0 == 0 || ci.hCursor.0.is_null() {
            return None; // game hid the cursor (e.g. in-game mouse look)
        }
        let key = ci.hCursor.0 as isize;
        if self.last != Some(key) {
            self.last = Some(key);
            self.image = load(device, ci.hCursor).ok().flatten();
        }
        Some((ci.ptScreenPos, self.image.as_ref()?))
    }
}

/// 32-bit top-down BGRA pixels of a GDI bitmap.
unsafe fn read_bitmap(hbm: HBITMAP) -> Option<(i32, i32, Vec<u8>)> {
    let mut bm = BITMAP::default();
    if GetObjectW(
        HGDIOBJ(hbm.0),
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bm as *mut BITMAP as *mut c_void),
    ) == 0
    {
        return None;
    }
    let (w, h) = (bm.bmWidth, bm.bmHeight);
    if w <= 0 || h <= 0 {
        return None;
    }
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0 as _,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let hdc = GetDC(HWND::default());
    let lines = GetDIBits(
        hdc,
        hbm,
        0,
        h as u32,
        Some(buf.as_mut_ptr() as *mut c_void),
        &mut info,
        DIB_RGB_COLORS,
    );
    ReleaseDC(HWND::default(), hdc);
    if lines == 0 {
        return None;
    }
    Some((w, h, buf))
}

fn load(device: &ID3D11Device, cursor: HCURSOR) -> Result<Option<CursorImage>> {
    unsafe {
        let mut ii = ICONINFO::default();
        GetIconInfo(HICON(cursor.0), &mut ii)?;
        let color = if ii.hbmColor.0.is_null() {
            None
        } else {
            read_bitmap(ii.hbmColor)
        };
        let mask = if ii.hbmMask.0.is_null() {
            None
        } else {
            read_bitmap(ii.hbmMask)
        };
        if !ii.hbmColor.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(ii.hbmColor.0));
        }
        if !ii.hbmMask.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(ii.hbmMask.0));
        }

        let (w, h, pixels) = match (color, mask) {
            // Colour cursor: use its alpha, or the AND mask if it has none.
            (Some((w, h, mut px)), mask) => {
                let has_alpha = px.chunks(4).any(|p| p[3] != 0);
                if !has_alpha {
                    for i in 0..(w * h) as usize {
                        let transparent = mask
                            .as_ref()
                            .map(|(_, _, m)| m[i * 4] != 0)
                            .unwrap_or(false);
                        px[i * 4 + 3] = if transparent { 0 } else { 255 };
                    }
                }
                (w, h, px)
            }
            // Monochrome cursor: top half AND mask, bottom half XOR mask.
            (None, Some((w, h2, m))) => {
                let h = h2 / 2;
                let mut px = vec![0u8; (w * h * 4) as usize];
                for i in 0..(w * h) as usize {
                    let and = m[i * 4] != 0;
                    let xor = m[(i + (w * h) as usize) * 4] != 0;
                    let (v, a) = match (and, xor) {
                        (false, false) => (0u8, 255u8), // black
                        (false, true) => (255, 255),    // white
                        (true, false) => (0, 0),        // transparent
                        (true, true) => (255, 255),     // "invert" -> white
                    };
                    px[i * 4..i * 4 + 4].copy_from_slice(&[v, v, v, a]);
                }
                (w, h, px)
            }
            _ => return Ok(None),
        };

        let desc = D3D11_TEXTURE2D_DESC {
            Width: w as u32,
            Height: h as u32,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_IMMUTABLE,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr() as *const c_void,
            SysMemPitch: (w * 4) as u32,
            SysMemSlicePitch: 0,
        };
        let mut tex = None;
        device.CreateTexture2D(&desc, Some(&init), Some(&mut tex))?;
        let tex = tex.unwrap();
        let mut srv = None;
        device.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
        Ok(Some(CursorImage {
            _tex: tex,
            srv: srv.unwrap(),
            w,
            h,
            hot_x: ii.xHotspot as i32,
            hot_y: ii.yHotspot as i32,
        }))
    }
}

//! The full-screen, click-through overlay window the scaled game is drawn into.

use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Once;

use windows::core::{w, Interface, Result};
use windows::Win32::Foundation::{BOOL, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11RenderTargetView, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709, DXGI_FORMAT_B8G8R8A8_UNORM,
    DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter, IDXGIDevice, IDXGIFactory2, IDXGIFactory5, IDXGISwapChain1, IDXGISwapChain3,
    DXGI_FEATURE_PRESENT_ALLOW_TEARING, DXGI_MWA_NO_ALT_ENTER, DXGI_PRESENT,
    DXGI_PRESENT_ALLOW_TEARING, DXGI_SCALING_NONE, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, PeekMessageW,
    PostMessageW, RegisterClassExW, SetLayeredWindowAttributes, SetWindowDisplayAffinity,
    SetWindowPos, ShowWindow, TranslateMessage, HMENU, HWND_TOPMOST, LWA_ALPHA, MSG, PM_REMOVE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, WDA_EXCLUDEFROMCAPTURE,
    WM_MOUSEACTIVATE, WM_MOUSEFIRST, WM_MOUSEHWHEEL, WM_MOUSELAST, WM_MOUSEWHEEL, WNDCLASSEXW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::settings::SyncMode;
use crate::win::Rect;

const MA_NOACTIVATE: isize = 3;

/// Game window that mouse input is forwarded to in VRR mode (0 = none).
static FORWARD_TO: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE);
    }
    // VRR mode: the overlay is a normal window, so it receives the clicks. Pass them on to
    // the game at the real cursor position (which is over the game window, as the cursor
    // is clipped there). Raw-input games read the mouse directly and don't need this.
    let game = FORWARD_TO.load(Ordering::Relaxed);
    if game != 0 && (WM_MOUSEFIRST..=WM_MOUSELAST).contains(&msg) {
        let game = HWND(game as *mut c_void);
        let mut forwarded_lp = lp;
        if msg != WM_MOUSEWHEEL && msg != WM_MOUSEHWHEEL {
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_ok() && ScreenToClient(game, &mut pt).as_bool() {
                forwarded_lp = LPARAM(((pt.y as u16 as isize) << 16) | (pt.x as u16 as isize));
            }
        }
        let _ = PostMessageW(game, msg, wp, forwarded_lp);
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn register_class() -> Result<()> {
    static ONCE: Once = Once::new();
    let mut result = Ok(());
    ONCE.call_once(|| unsafe {
        let instance = match GetModuleHandleW(None) {
            Ok(h) => h,
            Err(e) => {
                result = Err(e);
                return;
            }
        };
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: w!("EZGGScalerOverlay"),
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            result = Err(windows::core::Error::from_win32());
        }
    });
    result
}

pub struct Overlay {
    pub hwnd: HWND,
    pub rect: Rect,
    swapchain: IDXGISwapChain1,
    rtv: Option<ID3D11RenderTargetView>,
    tearing: bool,
    visible: bool,
}

impl Overlay {
    /// `hdr`: FP16 scRGB swap chain. `vrr`: plain (non-layered) window so Windows can give
    /// it independent flip (G-Sync/FreeSync, real tearing); clicks are forwarded to `game`.
    pub fn new(
        device: &ID3D11Device,
        rect: Rect,
        hdr: bool,
        vrr: bool,
        game: HWND,
    ) -> Result<Self> {
        register_class()?;
        FORWARD_TO.store(if vrr { game.0 as isize } else { 0 }, Ordering::Relaxed);
        let ex_style = if vrr {
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE
        } else {
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE
        };
        let hwnd = unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None)?.into();
            CreateWindowExW(
                ex_style,
                w!("EZGGScalerOverlay"),
                w!("EZGG Scaler"),
                WS_POPUP,
                rect.x,
                rect.y,
                rect.w,
                rect.h,
                HWND::default(),
                HMENU::default(),
                instance,
                None,
            )?
        };
        if !vrr {
            unsafe {
                // Layered + fully opaque: keeps the window click-through while DXGI flip
                // presentation still works.
                SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
            }
        }

        let dxgi_device: IDXGIDevice = device.cast()?;
        let adapter: IDXGIAdapter = unsafe { dxgi_device.GetAdapter()? };
        let factory: IDXGIFactory2 = unsafe { adapter.GetParent()? };

        let tearing = factory
            .cast::<IDXGIFactory5>()
            .map(|f5| unsafe {
                let mut allow = BOOL(0);
                f5.CheckFeatureSupport(
                    DXGI_FEATURE_PRESENT_ALLOW_TEARING,
                    &mut allow as *mut BOOL as *mut _,
                    std::mem::size_of::<BOOL>() as u32,
                )
                .is_ok()
                    && allow.as_bool()
            })
            .unwrap_or(false);

        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: rect.w as u32,
            Height: rect.h as u32,
            Format: if hdr {
                DXGI_FORMAT_R16G16B16A16_FLOAT
            } else {
                DXGI_FORMAT_B8G8R8A8_UNORM
            },
            Stereo: BOOL(0),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_NONE,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            Flags: if tearing {
                DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32
            } else {
                0
            },
        };
        let swapchain = unsafe { factory.CreateSwapChainForHwnd(device, hwnd, &desc, None, None)? };
        unsafe {
            let _ = factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);
            if hdr {
                // Linear scRGB: 1.0 = 80 nits, values above 1.0 are HDR highlights.
                let sc3: IDXGISwapChain3 = swapchain.cast()?;
                sc3.SetColorSpace1(DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709)?;
            }
        }

        let back: ID3D11Texture2D = unsafe { swapchain.GetBuffer(0)? };
        let mut rtv = None;
        unsafe { device.CreateRenderTargetView(&back, None, Some(&mut rtv))? };

        // Show the window right after the swap chain is created (the order that is known
        // to work for a layered + flip-model window). The render loop hides it again if
        // the game never sends a picture.
        let mut overlay = Self {
            hwnd,
            rect,
            swapchain,
            rtv,
            tearing,
            visible: false,
        };
        overlay.set_visible(true);
        Ok(overlay)
    }

    /// Hide the overlay from screen capture (needed for DXGI capture, which records the
    /// whole monitor and would otherwise capture our own output).
    pub fn exclude_from_capture(&self) {
        unsafe {
            let _ = SetWindowDisplayAffinity(self.hwnd, WDA_EXCLUDEFROMCAPTURE);
        }
    }

    pub fn rtv(&self) -> &ID3D11RenderTargetView {
        self.rtv.as_ref().expect("render target")
    }

    pub fn present(&self, sync: SyncMode) -> Result<()> {
        let (interval, flags) = match sync {
            SyncMode::Off if self.tearing => (0, DXGI_PRESENT_ALLOW_TEARING),
            SyncMode::Off | SyncMode::Default => (0, DXGI_PRESENT(0)),
            SyncMode::Vsync => (1, DXGI_PRESENT(0)),
            SyncMode::VsyncHalf => (2, DXGI_PRESENT(0)),
            SyncMode::VsyncThird => (3, DXGI_PRESENT(0)),
        };
        unsafe { self.swapchain.Present(interval, flags).ok() }
    }

    pub fn set_visible(&mut self, visible: bool) {
        if visible == self.visible {
            return;
        }
        self.visible = visible;
        unsafe {
            if visible {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            } else {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// Handle window messages for the overlay (it lives on the render thread).
    pub fn pump(&self) {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        FORWARD_TO.store(0, Ordering::Relaxed);
        self.rtv = None;
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

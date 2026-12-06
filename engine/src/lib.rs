//! EZGG Scaler engine.
//!
//! `Engine::start(hwnd, settings)` spawns a render thread that captures the game window
//! with Windows Graphics Capture, upscales it on the GPU and presents it full-screen in a
//! click-through overlay on the game's monitor. Everything D3D lives on that one thread.

mod capture;
mod hotkey;
mod overlay;
mod renderer;
pub mod settings;
mod shaders;
pub mod win;

use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{Interface, Result};
use windows::Win32::Foundation::{E_FAIL, RECT};
use windows::Win32::Graphics::Dxgi::IDXGIDevice1;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Magnification::{MagInitialize, MagShowSystemCursor, MagUninitialize};
use windows::Win32::UI::WindowsAndMessaging::{
    ClipCursor, GetForegroundWindow, SetForegroundWindow, ShowWindow, SW_RESTORE,
};

pub use hotkey::spawn_hotkey;
pub use settings::{FitMode, ScalerKind, Settings, Stats};
pub use win::{foreground_window, list_windows, WindowInfo};

use capture::Capture;
use overlay::Overlay;
use renderer::{create_device, Renderer};
use win::{hwnd_from, Rect};

pub(crate) fn err(msg: impl AsRef<str>) -> windows::core::Error {
    windows::core::Error::new(E_FAIL, msg.as_ref())
}

struct Shared {
    settings: Mutex<Settings>,
    stats: Mutex<Stats>,
    stop: AtomicBool,
    running: AtomicBool,
}

/// Handle to the scaler. Cheap to share between threads (wrap in `Arc`).
pub struct Engine {
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(Shared {
                settings: Mutex::new(Settings::default()),
                stats: Mutex::new(Stats {
                    state: "idle".into(),
                    ..Default::default()
                }),
                stop: AtomicBool::new(false),
                running: AtomicBool::new(false),
            }),
            thread: Mutex::new(None),
        }
    }

    /// Start scaling the given window (stops any current session first).
    pub fn start(&self, hwnd: i64, settings: Settings) {
        self.stop();
        let shared = self.shared.clone();
        shared.stop.store(false, Ordering::SeqCst);
        shared.running.store(true, Ordering::SeqCst);
        *shared.settings.lock().unwrap() = settings;
        *shared.stats.lock().unwrap() = Stats {
            state: "waiting".into(),
            ..Default::default()
        };

        let handle = std::thread::Builder::new()
            .name("ezgg-scaler-render".into())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| run(hwnd, &shared)));
                let error = match outcome {
                    Ok(Ok(())) => None,
                    Ok(Err(e)) => Some(e.message().to_string()),
                    Err(_) => Some("the render thread crashed".to_string()),
                };
                {
                    let mut stats = shared.stats.lock().unwrap();
                    stats.state = if error.is_some() { "error" } else { "idle" }.into();
                    stats.capture_fps = 0.0;
                    stats.present_fps = 0.0;
                    if error.is_some() {
                        stats.last_error = error;
                    }
                }
                shared.running.store(false, Ordering::SeqCst);
            })
            .expect("spawn render thread");
        *self.thread.lock().unwrap() = Some(handle);
    }

    /// Stop scaling and wait for the overlay to close.
    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.lock().unwrap().take() {
            let _ = t.join();
        }
    }

    /// Change settings while scaling is running (applies on the next frame).
    pub fn update_settings(&self, settings: Settings) {
        *self.shared.settings.lock().unwrap() = settings;
    }

    pub fn is_running(&self) -> bool {
        self.shared.running.load(Ordering::SeqCst)
    }

    pub fn stats(&self) -> Stats {
        self.shared.stats.lock().unwrap().clone()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Restores the mouse (unclipped, visible) no matter how the session ends.
struct CursorGuard {
    clipped: bool,
    hidden: bool,
    mag_ready: bool,
}

impl CursorGuard {
    fn new() -> Self {
        Self {
            clipped: false,
            hidden: false,
            mag_ready: false,
        }
    }

    fn update(&mut self, clip: Option<Rect>, hide: bool) {
        unsafe {
            match clip {
                Some(r) => {
                    let rc: RECT = r.to_win();
                    let _ = ClipCursor(Some(&rc as *const RECT));
                    self.clipped = true;
                }
                None if self.clipped => {
                    let _ = ClipCursor(None);
                    self.clipped = false;
                }
                None => {}
            }
            if hide != self.hidden {
                if !self.mag_ready {
                    self.mag_ready = MagInitialize().as_bool();
                }
                if self.mag_ready {
                    let _ = MagShowSystemCursor(!hide);
                }
                self.hidden = hide;
            }
        }
    }
}

impl Drop for CursorGuard {
    fn drop(&mut self) {
        self.update(None, false);
        if self.mag_ready {
            unsafe {
                let _ = MagUninitialize();
            }
        }
    }
}

fn run(game_raw: i64, shared: &Shared) -> Result<()> {
    unsafe {
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    let game = hwnd_from(game_raw);
    if !win::is_window(game) {
        return Err(err("that window no longer exists"));
    }
    {
        let mut stats = shared.stats.lock().unwrap();
        stats.game_title = win::window_title(game);
        stats.game_exe = win::window_exe(game);
    }

    // Optional countdown so you can click back into the game.
    let delay = shared.settings.lock().unwrap().delay_secs;
    let until = Instant::now() + Duration::from_secs(delay as u64);
    while Instant::now() < until {
        if shared.stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    if !Capture::is_supported() {
        return Err(err(
            "Windows Graphics Capture isn't available (needs Windows 10 1903 or newer)",
        ));
    }
    unsafe {
        if win::is_minimized(game) {
            let _ = ShowWindow(game, SW_RESTORE);
        }
        let _ = SetForegroundWindow(game);
    }

    let (device, ctx) = create_device()?;
    if let Ok(d1) = device.cast::<IDXGIDevice1>() {
        unsafe {
            let _ = d1.SetMaximumFrameLatency(1);
        }
    }
    let mut renderer = Renderer::new(&device, &ctx)?;
    let mon = win::monitor_rect(game);
    let mut overlay = Overlay::new(&device, mon)?;

    let mut settings = shared.settings.lock().unwrap().clone();
    let mut capture = Capture::new(&device, game, settings.capture_cursor)?;
    let mut cursor = CursorGuard::new();

    let mut captured = 0u32;
    let mut presented = 0u32;
    let mut window_start = Instant::now();
    shared.stats.lock().unwrap().state = "scaling".into();

    while !shared.stop.load(Ordering::SeqCst) {
        overlay.pump();
        if !win::is_window(game) {
            break; // game closed
        }

        let latest = shared.settings.lock().unwrap().clone();
        if latest.capture_cursor != settings.capture_cursor {
            capture.set_cursor(latest.capture_cursor);
        }
        settings = latest;

        let fg = unsafe { GetForegroundWindow() };
        let focused = fg == game || fg == overlay.hwnd;
        let show = !win::is_minimized(game) && (focused || !settings.hide_when_unfocused);
        overlay.set_visible(show);

        let client = win::client_rect_screen(game);
        cursor.update(
            if show && focused && settings.clip_cursor {
                client
            } else {
                None
            },
            show && focused && settings.capture_cursor,
        );

        let wait = Duration::from_millis(if show { 25 } else { 100 });
        if let Some(frame) = capture.next_frame(wait)? {
            captured += 1;
            if show {
                let crop = crop_rect(client, win::frame_bounds(game), frame.width, frame.height);
                renderer.upload(&frame.texture, crop)?;
                drop(frame); // hand the buffer back to the capture pool ASAP
                let dst = renderer.render(overlay.rtv(), mon.w as u32, mon.h as u32, &settings)?;
                overlay.present(settings.vsync)?;
                presented += 1;

                let mut stats = shared.stats.lock().unwrap();
                stats.src_width = crop.w as u32;
                stats.src_height = crop.h as u32;
                stats.dst_width = dst.w as u32;
                stats.dst_height = dst.h as u32;
            }
        }

        let elapsed = window_start.elapsed();
        if elapsed >= Duration::from_millis(500) {
            let secs = elapsed.as_secs_f32();
            let mut stats = shared.stats.lock().unwrap();
            stats.capture_fps = captured as f32 / secs;
            stats.present_fps = presented as f32 / secs;
            stats.state = if overlay.is_visible() {
                "scaling"
            } else {
                "paused"
            }
            .into();
            captured = 0;
            presented = 0;
            window_start = Instant::now();
        }
    }
    Ok(())
}

/// Work out which part of the captured window frame is the game's client area.
fn crop_rect(client: Option<Rect>, bounds: Option<Rect>, fw: u32, fh: u32) -> Rect {
    let full = Rect {
        x: 0,
        y: 0,
        w: fw as i32,
        h: fh as i32,
    };
    let (Some(c), Some(b)) = (client, bounds) else {
        return full;
    };
    let x = (c.x - b.x).clamp(0, fw as i32);
    let y = (c.y - b.y).clamp(0, fh as i32);
    let w = c.w.min(fw as i32 - x);
    let h = c.h.min(fh as i32 - y);
    if w < 16 || h < 16 {
        return full;
    }
    Rect { x, y, w, h }
}

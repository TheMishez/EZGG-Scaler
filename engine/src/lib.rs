//! EZGG Scaler engine.
//!
//! `Engine::start(hwnd, settings)` spawns a render thread that captures the game window
//! with Windows Graphics Capture, upscales it on the GPU and presents it full-screen in a
//! click-through overlay on the game's monitor. Everything D3D lives on that one thread.

mod capture;
mod cursor;
mod device;
mod dxgi_capture;
mod hotkey;
mod nis_coef;
mod overlay;
mod renderer;
pub mod settings;
mod shaders;
pub mod win;

use std::collections::VecDeque;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{Interface, Result};
use windows::Win32::Foundation::{E_FAIL, RECT};
use windows::Win32::Graphics::Dxgi::IDXGIDevice1;
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Magnification::{MagInitialize, MagShowSystemCursor, MagUninitialize};
use windows::Win32::UI::WindowsAndMessaging::{
    ClipCursor, GetForegroundWindow, SetForegroundWindow, ShowWindow, SystemParametersInfoW,
    SPI_GETMOUSESPEED, SPI_SETMOUSESPEED, SW_RESTORE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

pub use device::{list_gpus, GpuInfo};
pub use hotkey::{set_autostart, Hotkey, HotkeyManager};
pub use settings::{
    CaptureApi, Crop, FitMode, FrameGen, ScaleMode, ScalerKind, Settings, Stats, SyncMode,
};
pub use win::{foreground_window, list_displays, list_windows, DisplayInfo, WindowInfo};

use capture::Capture;
use cursor::CursorTracker;
use dxgi_capture::DupCapture;
use overlay::Overlay;
use renderer::{FrameSource, Renderer};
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

    /// Settings of the current session (or the last one).
    pub fn settings(&self) -> Settings {
        self.shared.settings.lock().unwrap().clone()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Restores the mouse (unclipped, visible, original speed) no matter how the session ends.
struct CursorGuard {
    clipped: bool,
    hidden: bool,
    mag_ready: bool,
    original_speed: Option<u32>,
}

impl CursorGuard {
    fn new() -> Self {
        Self {
            clipped: false,
            hidden: false,
            mag_ready: false,
            original_speed: None,
        }
    }

    /// `speed_scale` < 1 slows the pointer (e.g. 0.5 at 2x scaling). None = normal speed.
    fn update(&mut self, clip: Option<Rect>, hide: bool, speed_scale: Option<f32>) {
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
            match speed_scale {
                Some(k) => {
                    if self.original_speed.is_none() {
                        let mut speed: u32 = 10;
                        if SystemParametersInfoW(
                            SPI_GETMOUSESPEED,
                            0,
                            Some(&mut speed as *mut u32 as *mut std::ffi::c_void),
                            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                        )
                        .is_ok()
                        {
                            self.original_speed = Some(speed);
                            let new = ((speed as f32 * k).round() as u32).clamp(1, 20);
                            set_mouse_speed(new);
                        }
                    }
                }
                None => {
                    if let Some(orig) = self.original_speed.take() {
                        set_mouse_speed(orig);
                    }
                }
            }
        }
    }
}

/// Session-only change (not written to the registry), so a crash can't make it permanent.
unsafe fn set_mouse_speed(speed: u32) {
    let _ = SystemParametersInfoW(
        SPI_SETMOUSESPEED,
        0,
        Some(speed as usize as *mut std::ffi::c_void),
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    );
}

impl Drop for CursorGuard {
    fn drop(&mut self) {
        self.update(None, false, None);
        if self.mag_ready {
            unsafe {
                let _ = MagUninitialize();
            }
        }
    }
}

/// Restores the Windows timer resolution when the session ends.
struct TimerResolution;

impl TimerResolution {
    fn high() -> Self {
        unsafe {
            timeBeginPeriod(1);
        }
        TimerResolution
    }
}

impl Drop for TimerResolution {
    fn drop(&mut self) {
        unsafe {
            timeEndPeriod(1);
        }
    }
}

/// Either capture API behind one interface.
enum CaptureSource {
    Wgc(Capture),
    Dxgi(DupCapture),
}

impl CaptureSource {
    fn next_frame(&mut self, timeout: Duration) -> Result<Option<capture::Frame>> {
        match self {
            CaptureSource::Wgc(c) => c.next_frame(timeout),
            CaptureSource::Dxgi(d) => d.next_frame(timeout.as_millis() as u32),
        }
    }

    fn take_arrived(&mut self) -> u32 {
        match self {
            CaptureSource::Wgc(c) => c.take_arrived(),
            CaptureSource::Dxgi(d) => d.take_arrived(),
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

    unsafe {
        if win::is_minimized(game) {
            let _ = ShowWindow(game, SW_RESTORE);
        }
        let _ = SetForegroundWindow(game);
    }
    let _timer = TimerResolution::high();

    let mut settings = shared.settings.lock().unwrap().clone();

    // Where the scaled image goes.
    let mon = if settings.output_display >= 0 {
        win::list_displays()
            .into_iter()
            .nth(settings.output_display as usize)
            .map(|d| d.rect)
            .unwrap_or_else(|| win::monitor_rect(game))
    } else {
        win::monitor_rect(game)
    };
    let out_monitor = win::hmonitor_for_rect(mon);
    let refresh = win::monitor_refresh(out_monitor);

    // DXGI capture has to run on the GPU that drives the game's monitor.
    let dxgi_output = if settings.capture_api == CaptureApi::Dxgi {
        let found = device::find_output(win::hmonitor(game));
        if found.is_none() {
            return Err(err(
                "DXGI capture couldn't find the game's display. Try WGC.",
            ));
        }
        found
    } else {
        None
    };
    let (device, ctx, gpu_name) = match &dxgi_output {
        Some((adapter, _)) => device::create_device_on(adapter)?,
        None => device::create_device(settings.gpu)?,
    };
    // HDR only when asked for *and* Windows HDR is on for the output display.
    let hdr = settings.hdr
        && device::find_output(out_monitor)
            .map(|(_, o)| device::output_is_hdr(&o))
            .unwrap_or(false);
    {
        let mut stats = shared.stats.lock().unwrap();
        stats.gpu_name = gpu_name;
        stats.hdr_active = hdr;
        stats.capture_api = if dxgi_output.is_some() { "DXGI" } else { "WGC" }.into();
    }
    // Dual-GPU advice: the display should hang off the GPU that EZGG Scaler runs on,
    // otherwise every output frame is copied across PCIe.
    let mut notice = None;
    if settings.capture_api == CaptureApi::Dxgi && settings.gpu >= 0 {
        notice = Some(
            "DXGI capture always runs on the GPU driving the game's display, so Preferred GPU \
             is ignored. Use WGC capture for dual-GPU setups."
                .to_string(),
        );
    } else if let (Some((our_luid, our_name)), Some((out_adapter, _))) = (
        device::device_adapter(&device),
        device::find_output(out_monitor),
    ) {
        if device::adapter_luid(&out_adapter) != Some(our_luid) {
            notice = Some(format!(
                "EZGG Scaler is running on {our_name}, but the output display is plugged into a \
                 different GPU. For dual-GPU frame generation, connect the monitor to {our_name}."
            ));
        }
    }
    shared.stats.lock().unwrap().notice = notice;

    let dxgi1 = device.cast::<IDXGIDevice1>().ok();
    let mut latency = 0u32;

    let mut renderer = Renderer::new(&device, &ctx, hdr)?;
    let mut overlay = Overlay::new(&device, mon, hdr, settings.vrr, game)?;

    // We draw the cursor ourselves, so capture must never bake it into the frame.
    let mut capture = match dxgi_output {
        Some((_, output)) => {
            overlay.exclude_from_capture();
            CaptureSource::Dxgi(DupCapture::new(&device, &output, hdr)?)
        }
        None => {
            if !Capture::is_supported() {
                return Err(err(
                    "Windows Graphics Capture isn't available (needs Windows 10 1903 or newer)",
                ));
            }
            let buffers = settings.queue_target.clamp(1, 3) as i32 + 1;
            CaptureSource::Wgc(Capture::new(&device, game, false, hdr, buffers)?)
        }
    };
    let mut cursor = CursorGuard::new();
    let mut tracker = CursorTracker::default();
    let mut last_cursor: Option<(i32, i32)> = None;
    let mut scale_x = 1.0f32;
    let mut shown_fps = (0u32, 0u32);
    let mut last_frame: Option<Instant> = None;
    let started = Instant::now();

    // Frame generation pacing.
    let mut schedule: VecDeque<(Instant, FrameSource)> = VecDeque::new();
    let mut last_real: Option<Instant> = None;
    let mut avg_dt = Duration::from_millis(16);
    let mut fg_was_on = false;

    // Frame-time graph + latency.
    let mut frame_times: VecDeque<f32> = VecDeque::with_capacity(121);
    let mut last_present: Option<Instant> = None;
    let mut pending_arrival: Option<Instant> = None;
    let mut latency_ms = 0f32;
    let target_ms = 1000.0 / refresh.max(1) as f32;

    let mut presented = 0u32;
    let mut window_start = Instant::now();
    shared.stats.lock().unwrap().state = "scaling".into();

    while !shared.stop.load(Ordering::SeqCst) {
        overlay.pump();
        if !win::is_window(game) {
            break; // game closed
        }
        settings = shared.settings.lock().unwrap().clone();

        let want_latency = settings.max_frame_latency.clamp(1, 16);
        if want_latency != latency {
            if let Some(d1) = &dxgi1 {
                unsafe {
                    let _ = d1.SetMaximumFrameLatency(want_latency);
                }
            }
            latency = want_latency;
        }

        let fg = unsafe { GetForegroundWindow() };
        let focused = fg == game || fg == overlay.hwnd;
        // Only cover the screen while frames are really arriving.
        let receiving = last_frame
            .map(|t| t.elapsed() < Duration::from_millis(1500))
            .unwrap_or(false);
        let wanted = !win::is_minimized(game) && (focused || !settings.hide_when_unfocused);
        let starting = last_frame.is_none() && started.elapsed() < Duration::from_secs(2);
        let show = wanted && (receiving || starting);
        overlay.set_visible(show);

        let fg_on = settings.frame_gen != FrameGen::Off && show;
        if fg_on != fg_was_on {
            renderer.reset_history();
            schedule.clear();
            last_real = None;
            fg_was_on = fg_on;
        }

        let client = win::client_rect_screen(game);
        // Only take over the mouse while the overlay is actually on screen.
        let active = overlay.is_visible() && focused && renderer.has_frame();
        cursor.update(
            if active && settings.clip_cursor {
                client
            } else {
                None
            },
            active,
            if active && settings.adjust_cursor_speed && scale_x > 1.01 {
                Some(1.0 / scale_x)
            } else {
                None
            },
        );

        // Wait for the game, but never past the next scheduled (generated) frame.
        let now = Instant::now();
        let wait = match schedule.front() {
            Some((due, _)) => {
                let left = due.saturating_duration_since(now);
                left.saturating_sub(Duration::from_micros(1000))
            }
            None => Duration::from_millis(if show { 4 } else { 100 }),
        };
        let mut to_present: Option<FrameSource> = None;

        if let Some(frame) = capture.next_frame(wait)? {
            last_frame = Some(Instant::now());
            if show {
                let origin = frame
                    .origin
                    .map(|(x, y)| Rect { x, y, w: 0, h: 0 })
                    .or_else(|| win::frame_bounds(game));
                let crop = apply_user_crop(
                    crop_rect(client, origin, frame.width, frame.height),
                    &settings.crop,
                );
                renderer.upload(&frame.texture, crop, fg_on)?;
                drop(frame); // hand the buffer back to the capture pool ASAP
                pending_arrival = Some(Instant::now());
                {
                    let mut stats = shared.stats.lock().unwrap();
                    stats.src_width = crop.w as u32;
                    stats.src_height = crop.h as u32;
                }

                if fg_on {
                    renderer.update_flow(settings.fg_performance)?;
                    let t_now = Instant::now();
                    if let Some(prev) = last_real {
                        let dt = t_now - prev;
                        if dt < Duration::from_millis(250) {
                            avg_dt = avg_dt.mul_f32(0.8) + dt.mul_f32(0.2);
                        }
                    }
                    last_real = Some(t_now);
                    schedule.clear();
                    if renderer.can_interpolate() {
                        let steps = match settings.frame_gen.multiplier() {
                            Some(m) => m,
                            None => {
                                let target = if settings.fg_target_fps > 0 {
                                    settings.fg_target_fps
                                } else {
                                    refresh
                                } as f32;
                                let base = 1.0 / avg_dt.as_secs_f32().max(1e-4);
                                (target / base).round().clamp(1.0, 8.0) as u32
                            }
                        };
                        // Spread the generated frames evenly over one game frame, then show
                        // the real one. (Interpolation needs the next frame, so this is one
                        // frame behind the game, the same trade-off every frame generator makes.)
                        let step = avg_dt / steps;
                        for k in 1..steps {
                            schedule.push_back((
                                t_now + step * (k - 1),
                                FrameSource::Interp(k as f32 / steps as f32),
                            ));
                        }
                        schedule.push_back((t_now + step * (steps - 1), FrameSource::Current));
                    } else {
                        to_present = Some(FrameSource::Current);
                    }
                } else {
                    to_present = Some(FrameSource::Current);
                }
            }
        }
        if !show {
            schedule.clear();
        }

        // Scheduled frames: spin the last fraction of a millisecond for precise pacing.
        if let Some(&(due, _)) = schedule.front() {
            let left = due.saturating_duration_since(Instant::now());
            if left <= Duration::from_micros(1500) {
                while Instant::now() < due {
                    std::hint::spin_loop();
                }
            }
            let now = Instant::now();
            while let Some(&(due, src)) = schedule.front() {
                if due > now {
                    break;
                }
                schedule.pop_front();
                to_present = Some(src); // if several are overdue, only the newest is shown
            }
        }

        let draw_cursor = active && !settings.hide_cursor;
        let cursor_now = if draw_cursor {
            tracker
                .current(&device)
                .map(|(pt, img)| (pt, img.w, img.h, img.hot_x, img.hot_y, img.srv.clone()))
        } else {
            None
        };
        let cursor_key = cursor_now.as_ref().map(|c| (c.0.x, c.0.y));
        if to_present.is_none() && show && schedule.is_empty() && cursor_key != last_cursor {
            to_present = Some(FrameSource::Current);
        }

        if let (Some(src), true) = (to_present, renderer.has_frame()) {
            let dst = renderer.render(overlay.rtv(), mon.w as u32, mon.h as u32, &settings, src)?;
            if let Some(c) = client {
                scale_x = dst.w as f32 / c.w.max(1) as f32;
            }
            if let (Some((pt, w, h, hx, hy, srv)), Some(c)) = (cursor_now.as_ref(), client) {
                // Map the real cursor (over the small game window) into the scaled image.
                let rx = (pt.x - c.x) as f32 / c.w.max(1) as f32;
                let ry = (pt.y - c.y) as f32 / c.h.max(1) as f32;
                if (0.0..=1.0).contains(&rx) && (0.0..=1.0).contains(&ry) {
                    let k = if settings.scale_cursor {
                        scale_x.max(1.0)
                    } else {
                        1.0
                    };
                    let x = dst.x + (rx * dst.w as f32) as i32 - (*hx as f32 * k) as i32;
                    let y = dst.y + (ry * dst.h as f32) as i32 - (*hy as f32 * k) as i32;
                    let (cw, ch) = ((*w as f32 * k) as i32, (*h as f32 * k) as i32);
                    renderer.draw_cursor(overlay.rtv(), x, y, cw, ch, srv);
                }
            }
            let mut oy = 12.0;
            if settings.draw_fps {
                let output = if fg_on { Some(shown_fps.1) } else { None };
                oy +=
                    renderer.draw_number(overlay.rtv(), 12.0, oy, shown_fps.0, output, false) + 4.0;
            }
            if settings.draw_graph {
                oy += renderer.draw_number(
                    overlay.rtv(),
                    12.0,
                    oy,
                    latency_ms.round() as u32,
                    None,
                    true,
                ) + 4.0;
                let times: Vec<f32> = frame_times.iter().copied().collect();
                renderer.draw_graph(overlay.rtv(), 12.0, oy, 240.0, 60.0, &times, target_ms)?;
            }
            overlay.present(settings.sync_mode)?;
            presented += 1;
            last_cursor = cursor_key;

            let now = Instant::now();
            if let Some(prev) = last_present {
                frame_times.push_back((now - prev).as_secs_f32() * 1000.0);
                if frame_times.len() > 120 {
                    frame_times.pop_front();
                }
            }
            last_present = Some(now);
            if src == FrameSource::Current {
                if let Some(arrived) = pending_arrival.take() {
                    let ms = (now - arrived).as_secs_f32() * 1000.0;
                    latency_ms = if latency_ms == 0.0 {
                        ms
                    } else {
                        latency_ms * 0.9 + ms * 0.1
                    };
                }
            }

            let mut stats = shared.stats.lock().unwrap();
            stats.dst_width = dst.w as u32;
            stats.dst_height = dst.h as u32;
        }

        let elapsed = window_start.elapsed();
        if elapsed >= Duration::from_millis(500) {
            let secs = elapsed.as_secs_f32();
            let mut stats = shared.stats.lock().unwrap();
            stats.capture_fps = capture.take_arrived() as f32 / secs;
            stats.present_fps = presented as f32 / secs;
            stats.frame_times = frame_times.iter().copied().collect();
            stats.frame_time_ms = if frame_times.is_empty() {
                0.0
            } else {
                frame_times.iter().sum::<f32>() / frame_times.len() as f32
            };
            stats.latency_ms = latency_ms;
            // The on-screen counter shows the game's real frame rate (and output with FG).
            shown_fps = (
                stats.capture_fps.round() as u32,
                stats.present_fps.round() as u32,
            );
            stats.state = if overlay.is_visible() {
                "scaling"
            } else if wanted && !receiving && started.elapsed() > Duration::from_secs(2) {
                "no_frames"
            } else if wanted {
                "waiting"
            } else {
                "paused"
            }
            .into();
            presented = 0;
            window_start = Instant::now();
        }
    }
    Ok(())
}

/// Trim the user's crop margins off a source rectangle (keeps at least 16x16).
fn apply_user_crop(r: Rect, c: &settings::Crop) -> Rect {
    let (l, t, rr, b) = (c.left as i32, c.top as i32, c.right as i32, c.bottom as i32);
    let w = r.w - l - rr;
    let h = r.h - t - b;
    if w < 16 || h < 16 {
        return r;
    }
    Rect {
        x: r.x + l,
        y: r.y + t,
        w,
        h,
    }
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

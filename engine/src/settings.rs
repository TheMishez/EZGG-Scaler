//! User-facing scaling settings. Shared by the engine, the UI and saved profiles.
//! Unknown/missing fields fall back to defaults, so old config files keep loading.

use serde::{Deserialize, Serialize};

/// Which upscaling algorithm to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ScalerKind {
    /// No scaling: show the game 1:1 in the centre (useful later with frame generation).
    Off,
    /// AMD FidelityFX Super Resolution 1 (EASU). Best all-round choice for 3D games.
    #[default]
    Fsr1,
    /// Lanczos-3 with anti-ringing. Very sharp, great for 2D / UI-heavy games.
    Lanczos,
    /// Catmull-Rom bicubic. Smooth and clean.
    Bicubic,
    /// Plain bilinear.
    Bilinear,
    /// Sharp bilinear: crisp pixels without shimmer at non-integer scales. Pixel art.
    SharpBilinear,
    /// Nearest neighbour forced to whole-number scale factors. Perfect pixel art.
    Integer,
    /// Nearest neighbour at any scale factor.
    Nearest,
    /// NVIDIA Image Scaling: edge-adaptive upscale + built-in sharpening.
    Nis,
    /// Anime4K CNN x2 (medium): neural-network upscaler for anime / cel-shaded art.
    Anime4k,
    /// xBR level 2: smooths jaggies in pixel art while keeping it sharp.
    Xbr,
}

/// How frames are grabbed from the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CaptureApi {
    /// Windows Graphics Capture: captures just the game window.
    #[default]
    Wgc,
    /// DXGI Desktop Duplication: captures the whole monitor (lower overhead on some PCs).
    Dxgi,
}

/// Frame generation multiplier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FrameGen {
    #[default]
    Off,
    X2,
    X3,
    X4,
    /// Generate as many frames as needed to hit `fg_target_fps`.
    Adaptive,
}

impl FrameGen {
    pub fn multiplier(self) -> Option<u32> {
        match self {
            FrameGen::X2 => Some(2),
            FrameGen::X3 => Some(3),
            FrameGen::X4 => Some(4),
            _ => None,
        }
    }
}

/// How big the output is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ScaleMode {
    /// As big as fits the display (respecting `FitMode`).
    #[default]
    Auto,
    /// Multiply the game resolution by `custom_factor`.
    Custom,
}

/// How the scaled image is fitted to the monitor in Auto mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FitMode {
    /// Keep the game's aspect ratio, black bars where needed.
    #[default]
    AspectRatio,
    /// Fill the whole monitor, ignoring aspect ratio.
    Stretch,
}

/// How frames are presented to the display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SyncMode {
    /// No sync, tearing allowed. Lowest latency.
    #[default]
    Off,
    /// Let Windows compose the frame (no tearing, no waiting).
    Default,
    /// Wait for every refresh.
    Vsync,
    /// Present every 2nd refresh.
    VsyncHalf,
    /// Present every 3rd refresh.
    VsyncThird,
}

/// Pixels to trim off each edge of the game image before scaling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Crop {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    // Scaling
    pub scaler: ScalerKind,
    pub scale_mode: ScaleMode,
    /// Used when `scale_mode` is Custom, e.g. 1.5 or 2.0.
    pub custom_factor: f32,
    pub fit: FitMode,
    /// 0.0 = off, 1.0 = maximum (FSR RCAS sharpening, applied after any scaler).
    pub sharpness: f32,

    // Frame generation
    pub frame_gen: FrameGen,
    /// Adaptive mode target. 0 = the monitor's refresh rate.
    pub fg_target_fps: u32,
    /// Cheaper motion estimation (quarter resolution) for weaker GPUs.
    pub fg_performance: bool,

    // Rendering
    pub sync_mode: SyncMode,
    /// 1 = lowest latency. Higher can smooth out stutter on weaker GPUs.
    pub max_frame_latency: u32,
    /// Show an FPS counter in the top-left corner of the overlay.
    pub draw_fps: bool,
    /// Show a frame-time graph and the added latency under the FPS counter.
    pub draw_graph: bool,
    /// Keep HDR games in HDR (FP16 scRGB pipeline) when the display has HDR on.
    pub hdr: bool,
    /// Present as a normal (non-layered) full-screen window so G-Sync / FreeSync and
    /// true tearing can engage. Experimental: mouse clicks are forwarded to the game.
    pub vrr: bool,

    // Cursor
    /// Keep the mouse locked inside the game window while scaling.
    pub clip_cursor: bool,
    /// Slow the mouse down by the scale factor so it feels normal on the bigger image.
    pub adjust_cursor_speed: bool,
    /// Don't draw any cursor at all.
    pub hide_cursor: bool,
    /// Draw the cursor enlarged by the scale factor (otherwise normal size).
    pub scale_cursor: bool,

    // Capture
    pub capture_api: CaptureApi,
    /// Frames the capture may queue (1 = lowest latency).
    pub queue_target: u32,
    pub crop: Crop,

    // GPU & display (apply the next time scaling starts)
    /// Index into `list_displays()`, or -1 for the game's own monitor.
    pub output_display: i32,
    /// Index into `list_gpus()`, or -1 for automatic.
    pub gpu: i32,

    // Behaviour
    /// Hide the overlay when you alt-tab away from the game.
    pub hide_when_unfocused: bool,
    /// Seconds to wait before scaling starts (gives you time to click into the game).
    pub delay_secs: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            scaler: ScalerKind::Fsr1,
            scale_mode: ScaleMode::Auto,
            custom_factor: 2.0,
            fit: FitMode::AspectRatio,
            sharpness: 0.5,
            frame_gen: FrameGen::Off,
            fg_target_fps: 0,
            fg_performance: false,
            sync_mode: SyncMode::Off,
            max_frame_latency: 1,
            draw_fps: false,
            draw_graph: false,
            hdr: false,
            vrr: false,
            clip_cursor: true,
            adjust_cursor_speed: false,
            hide_cursor: false,
            scale_cursor: false,
            capture_api: CaptureApi::Wgc,
            queue_target: 1,
            crop: Crop::default(),
            output_display: -1,
            gpu: -1,
            hide_when_unfocused: true,
            delay_secs: 0,
        }
    }
}

/// Live numbers shown in the UI.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Stats {
    /// "idle", "waiting", "scaling", "paused" or "error".
    pub state: String,
    pub game_title: String,
    pub game_exe: String,
    pub src_width: u32,
    pub src_height: u32,
    pub dst_width: u32,
    pub dst_height: u32,
    /// Frames per second the game is delivering.
    pub capture_fps: f32,
    /// Frames per second EZGG Scaler is presenting.
    pub present_fps: f32,
    /// Whether the HDR pipeline is active for this session.
    pub hdr_active: bool,
    /// Capture API actually in use ("WGC" / "DXGI").
    pub capture_api: String,
    /// Average time between presented frames (ms).
    pub frame_time_ms: f32,
    /// Recent frame times (ms), oldest first, for the UI graph.
    pub frame_times: Vec<f32>,
    /// Average time from a game frame arriving to it being on screen (ms). With frame
    /// generation this includes the one-frame hold that interpolation needs.
    pub latency_ms: f32,
    /// Non-fatal setup advice (e.g. dual-GPU display wiring).
    pub notice: Option<String>,
    pub gpu_name: String,
    pub last_error: Option<String>,
}

//! User-facing scaling settings. Shared by the engine, the UI and saved profiles.

use serde::{Deserialize, Serialize};

/// Which upscaling algorithm to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ScalerKind {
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
}

/// How the scaled image is fitted to the monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FitMode {
    /// Keep the game's aspect ratio, black bars where needed.
    #[default]
    AspectRatio,
    /// Fill the whole monitor, ignoring aspect ratio.
    Stretch,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub scaler: ScalerKind,
    pub fit: FitMode,
    /// 0.0 = off, 1.0 = maximum (FSR RCAS sharpening, applied after any scaler).
    pub sharpness: f32,
    /// Draw the cursor inside the scaled image (and hide the real one).
    pub capture_cursor: bool,
    /// Keep the mouse locked inside the game window while scaling.
    pub clip_cursor: bool,
    /// Hide the overlay when you alt-tab away from the game.
    pub hide_when_unfocused: bool,
    /// Wait for vertical sync when presenting. Off = lowest latency (tearing allowed).
    pub vsync: bool,
    /// Seconds to wait before scaling starts (gives you time to click into the game).
    pub delay_secs: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            scaler: ScalerKind::Fsr1,
            fit: FitMode::AspectRatio,
            sharpness: 0.5,
            capture_cursor: true,
            clip_cursor: true,
            hide_when_unfocused: true,
            vsync: false,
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
    pub last_error: Option<String>,
}

# EZGG Scaler

Upscale any windowed game to full screen — by **EZGGco**.

Run your game in a smaller window (for example 1280×720), press **Ctrl + Alt + S**, and EZGG Scaler
captures it, upscales it on your GPU and shows it full screen on top, with mouse clicks passing
straight through to the game.

## Features (v0.1)

| | |
|---|---|
| **Scaling types** | FSR 1 (AMD EASU), Lanczos-3 (anti-ringing), Bicubic, Bilinear, Sharp Bilinear, Integer, Nearest Neighbour |
| **Sharpening** | AMD FSR RCAS with a 0–100% slider, works with every scaling type |
| **Fit** | Keep aspect ratio (letterboxed) or stretch to fill. Integer always uses whole-number scales |
| **Capture** | Windows Graphics Capture: no yellow border on Windows 11, crops to the game's client area automatically, follows window resizes |
| **Mouse** | Scaled cursor (real one hidden), cursor locked to the game window |
| **Latency** | Newest-frame-only capture, frame latency 1, V-Sync off with tearing allowed by default |
| **Quality of life** | Per-game profiles that load automatically (by .exe), pauses when you alt-tab, live FPS/resolution stats, settings apply live while scaling |

## Roadmap

- **v0.2** – Frame generation (2×/3×/4× + adaptive), built from scratch on compute-shader optical flow
- NVIDIA Image Scaling (NIS), Anime4K, xBR
- Desktop Duplication capture option, HDR, multi-monitor output selection
- Cursor speed matching, custom hotkeys, FPS overlay, dual-GPU (render on one GPU, scale on another)

## Building

Built in Rust (engine: Direct3D 11 + Windows Graphics Capture, UI: Tauri 2). Windows 10 1903+ only.

```powershell
# one-time
winget install Rustlang.Rustup
cargo install tauri-cli --version "^2" --locked

# run in dev
cd app
cargo tauri dev

# build the .exe + installer (target\release\bundle\nsis)
cargo tauri build
```

Every push is also built by GitHub Actions — download the latest `.exe` and installer from the
**Actions** tab → newest run → **Artifacts**.

## Layout

```
engine/            Rust library: capture, overlay window, GPU scaling pipeline, hotkey
  shaders/         HLSL (compiled at startup by Windows' built-in d3dcompiler)
app/src-tauri/     Tauri app: commands, profiles (%APPDATA%\EZGG Scaler\config.json)
app/ui/            Settings UI (plain HTML/CSS/JS)
```

EZGG Scaler is an independent project and is not affiliated with Lossless Scaling.
Third-party code: see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

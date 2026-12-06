# EZGG Scaler

Upscale any windowed game to full screen — by **EZGGco**.

Run your game in a smaller window (for example 1280×720), press **Ctrl + Alt + S**, and EZGG Scaler
captures it, upscales it on your GPU and shows it full screen on top, with mouse clicks passing
straight through to the game.

## Features

| | |
|---|---|
| **Scaling types** | FSR 1 (AMD), NIS (NVIDIA), Anime4K CNN, xBR, Lanczos-3, Bicubic, Bilinear, Sharp Bilinear, Integer, Nearest Neighbor, Off |
| **Frame generation** | X2 / X3 / X4 / Adaptive (target FPS), GPU optical flow + motion-compensated interpolation, performance mode |
| **Sharpening** | AMD FSR RCAS 0–100% (NIS uses its own built-in sharpening) |
| **Mode** | Auto (aspect ratio / fullscreen) or Custom scale factor |
| **Capture** | WGC (window, no yellow border on Win 11) or DXGI Desktop Duplication, queue target, auto + manual crop |
| **Rendering** | Sync modes (Off/Default/Vsync/½/⅓), max frame latency, Draw FPS (base/output), HDR (scRGB FP16), G-Sync/FreeSync mode (beta) |
| **Cursor** | Clip, adjust speed, hide, scale |
| **GPU & display** | Preferred GPU, output display |
| **Quality of life** | Per-game profiles (auto-load by .exe), pause when alt-tabbed, live stats, settings apply live, never black-screens if the game stops sending frames |

## Roadmap

- Dual-GPU frame generation (render on one GPU, generate on another)
- Custom hotkeys, cursor speed matching for raw-input-less games
- Frame generation quality: occlusion masks, HUD detection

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

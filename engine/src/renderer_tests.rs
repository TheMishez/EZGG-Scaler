//! GPU tests on WARP (Windows' software GPU), so they run on build machines with no
//! graphics card. They render real images through the pipeline and check the pixels.

use super::*;
use crate::settings::{ScaleMode, SyncMode};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;

fn warp_device() -> (ID3D11Device, ID3D11DeviceContext) {
    let mut device = None;
    let mut ctx = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_WARP,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )
        .expect("WARP device");
    }
    (device.unwrap(), ctx.unwrap())
}

fn texture(
    device: &ID3D11Device,
    w: u32,
    h: u32,
    format: DXGI_FORMAT,
    bind: u32,
    pixels: Option<&[u8]>,
    bytes_per_pixel: u32,
) -> ID3D11Texture2D {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let init = pixels.map(|p| D3D11_SUBRESOURCE_DATA {
        pSysMem: p.as_ptr() as *const c_void,
        SysMemPitch: w * bytes_per_pixel,
        SysMemSlicePitch: 0,
    });
    let mut tex = None;
    unsafe {
        device
            .CreateTexture2D(&desc, init.as_ref().map(|i| i as *const _), Some(&mut tex))
            .expect("texture");
    }
    tex.unwrap()
}

/// Read back the raw bytes of one pixel.
fn read_raw(
    device: &ID3D11Device,
    ctx: &ID3D11DeviceContext,
    tex: &ID3D11Texture2D,
    x: u32,
    y: u32,
    bpp: usize,
) -> Vec<u8> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { tex.GetDesc(&mut desc) };
    desc.Usage = D3D11_USAGE_STAGING;
    desc.BindFlags = 0;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    let mut staging = None;
    unsafe {
        device
            .CreateTexture2D(&desc, None, Some(&mut staging))
            .unwrap();
        let staging = staging.unwrap();
        ctx.CopyResource(&staging, tex);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .unwrap();
        let row = (mapped.pData as *const u8).add((y * mapped.RowPitch) as usize);
        let p = std::slice::from_raw_parts(row.add(x as usize * bpp), bpp).to_vec();
        ctx.Unmap(&staging, 0);
        p
    }
}

/// BGRA8 pixel brightness (sum of B, G, R).
fn brightness(
    device: &ID3D11Device,
    ctx: &ID3D11DeviceContext,
    tex: &ID3D11Texture2D,
    x: u32,
    y: u32,
) -> u32 {
    let p = read_raw(device, ctx, tex, x, y, 4);
    p[0] as u32 + p[1] as u32 + p[2] as u32
}

fn half_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = ((h >> 10) & 0x1f) as i32;
    let man = (h & 0x3ff) as f32;
    let v = match exp {
        0 => man * 2f32.powi(-24),
        31 => f32::INFINITY,
        e => (1.0 + man / 1024.0) * 2f32.powi(e - 15),
    };
    sign * v
}

fn f32_to_half(f: f32) -> u16 {
    // Good enough for the simple values used in tests (normal range only).
    if f == 0.0 {
        return 0;
    }
    let bits = f.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let man = ((bits >> 13) & 0x3ff) as u16;
    sign | ((exp.clamp(1, 30) as u16) << 10) | man
}

fn output_target(
    device: &ID3D11Device,
    w: u32,
    h: u32,
    format: DXGI_FORMAT,
) -> (ID3D11Texture2D, ID3D11RenderTargetView) {
    let out = texture(
        device,
        w,
        h,
        format,
        D3D11_BIND_RENDER_TARGET.0 as u32,
        None,
        4,
    );
    let mut rtv = None;
    unsafe {
        device
            .CreateRenderTargetView(&out, None, Some(&mut rtv))
            .unwrap()
    };
    (out, rtv.unwrap())
}

const ALL_SCALERS: [ScalerKind; 11] = [
    ScalerKind::Off,
    ScalerKind::Fsr1,
    ScalerKind::Lanczos,
    ScalerKind::Bicubic,
    ScalerKind::Bilinear,
    ScalerKind::SharpBilinear,
    ScalerKind::Integer,
    ScalerKind::Nearest,
    ScalerKind::Nis,
    ScalerKind::Anime4k,
    ScalerKind::Xbr,
];

#[test]
fn every_scaler_draws_a_picture() {
    let (device, ctx) = warp_device();
    let mut renderer = Renderer::new(&device, &ctx, false).expect("renderer");

    // 512x384 grey-ish gradient "game frame" (4:3, so the output is letterboxed).
    let (sw, sh) = (512u32, 384u32);
    let mut px = vec![0u8; (sw * sh * 4) as usize];
    for y in 0..sh {
        for x in 0..sw {
            let i = ((y * sw + x) * 4) as usize;
            px[i] = 80 + (x % 100) as u8;
            px[i + 1] = 120;
            px[i + 2] = 60 + (y % 100) as u8;
            px[i + 3] = 255;
        }
    }
    let frame = texture(
        &device,
        sw,
        sh,
        DXGI_FORMAT_B8G8R8A8_UNORM,
        D3D11_BIND_SHADER_RESOURCE.0 as u32,
        Some(&px),
        4,
    );
    // 16:9 "monitor": 1.875x for Auto fit (inside NIS's direct 2x range).
    let (mw, mh) = (1280u32, 720u32);
    let (out, rtv) = output_target(&device, mw, mh, DXGI_FORMAT_B8G8R8A8_UNORM);
    renderer
        .upload(
            &frame,
            Rect {
                x: 0,
                y: 0,
                w: sw as i32,
                h: sh as i32,
            },
            false,
        )
        .unwrap();

    let mut failures = Vec::new();
    for scaler in ALL_SCALERS {
        for (mode, factor) in [(ScaleMode::Auto, 1.0f32), (ScaleMode::Custom, 1.5)] {
            for sharpness in [0.0f32, 0.5, 1.0] {
                let settings = Settings {
                    scaler,
                    sharpness,
                    scale_mode: mode,
                    custom_factor: factor,
                    sync_mode: SyncMode::Off,
                    ..Settings::default()
                };
                let dst = renderer
                    .render(&rtv, mw, mh, &settings, FrameSource::Current)
                    .unwrap();
                let cx = (dst.x + dst.w / 2) as u32;
                let cy = (dst.y + dst.h / 2) as u32;
                let b = brightness(&device, &ctx, &out, cx, cy);
                if b <= 150 {
                    failures.push(format!(
                        "{scaler:?} {mode:?} sharp {sharpness}: dark output {b} (dst {dst:?})"
                    ));
                }
                if dst.x > 2 {
                    let bar = brightness(&device, &ctx, &out, 1, cy);
                    if bar > 10 {
                        failures.push(format!("{scaler:?}: letterbox bar not black ({bar})"));
                    }
                }
            }
        }
    }
    // NIS beyond 2x (upscale 2x, then Lanczos).
    let settings = Settings {
        scaler: ScalerKind::Nis,
        scale_mode: ScaleMode::Custom,
        custom_factor: 3.0,
        ..Settings::default()
    };
    let (big_out, big_rtv) = output_target(&device, 1920, 1200, DXGI_FORMAT_B8G8R8A8_UNORM);
    let dst = renderer
        .render(&big_rtv, 1920, 1200, &settings, FrameSource::Current)
        .unwrap();
    let b = brightness(
        &device,
        &ctx,
        &big_out,
        (dst.x + dst.w / 2) as u32,
        (dst.y + dst.h / 2) as u32,
    );
    if b <= 150 {
        failures.push(format!("NIS 3x: dark output {b}"));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn hdr_keeps_highlights_above_sdr_white() {
    let (device, ctx) = warp_device();
    let mut renderer = Renderer::new(&device, &ctx, true).expect("renderer");
    let (sw, sh) = (256u32, 144u32);
    // scRGB value 3.0 (= 240 nits) everywhere.
    let h3 = f32_to_half(3.0).to_le_bytes();
    let one = f32_to_half(1.0).to_le_bytes();
    let mut px = Vec::with_capacity((sw * sh * 8) as usize);
    for _ in 0..sw * sh {
        px.extend_from_slice(&h3);
        px.extend_from_slice(&h3);
        px.extend_from_slice(&h3);
        px.extend_from_slice(&one);
    }
    let frame = texture(
        &device,
        sw,
        sh,
        DXGI_FORMAT_R16G16B16A16_FLOAT,
        D3D11_BIND_SHADER_RESOURCE.0 as u32,
        Some(&px),
        8,
    );
    let (out, rtv) = output_target(&device, 512, 288, DXGI_FORMAT_R16G16B16A16_FLOAT);
    renderer
        .upload(
            &frame,
            Rect {
                x: 0,
                y: 0,
                w: sw as i32,
                h: sh as i32,
            },
            false,
        )
        .unwrap();
    for scaler in ALL_SCALERS {
        for sharpness in [0.0f32, 0.5] {
            let settings = Settings {
                scaler,
                sharpness,
                ..Settings::default()
            };
            let dst = renderer
                .render(&rtv, 512, 288, &settings, FrameSource::Current)
                .unwrap();
            let p = read_raw(
                &device,
                &ctx,
                &out,
                (dst.x + dst.w / 2) as u32,
                (dst.y + dst.h / 2) as u32,
                8,
            );
            let r = half_to_f32(u16::from_le_bytes([p[0], p[1]]));
            assert!(
                r > 2.0,
                "{scaler:?} sharp {sharpness}: HDR highlight clipped to {r}"
            );
        }
    }
}

/// A 64x64 white square on black moves 32 px right between two frames. The generated
/// middle frame must show it half-way (not two ghosted half-bright squares).
#[test]
fn frame_generation_moves_objects_halfway() {
    let (device, ctx) = warp_device();
    let mut renderer = Renderer::new(&device, &ctx, false).expect("renderer");
    let (sw, sh) = (640u32, 360u32);
    let frame_with_square = |left: u32| {
        let mut px = vec![0u8; (sw * sh * 4) as usize];
        for y in 0..sh {
            for x in 0..sw {
                let i = ((y * sw + x) * 4) as usize;
                // Faint static texture so the background has something to match on.
                let bg = ((x * 7 + y * 13) % 23) as u8;
                let inside = x >= left && x < left + 64 && (148..212).contains(&y);
                let v = if inside { 255 } else { bg };
                px[i..i + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        texture(
            &device,
            sw,
            sh,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_BIND_SHADER_RESOURCE.0 as u32,
            Some(&px),
            4,
        )
    };
    let a = frame_with_square(200);
    let b = frame_with_square(232);
    let crop = Rect {
        x: 0,
        y: 0,
        w: sw as i32,
        h: sh as i32,
    };

    renderer.upload(&a, crop, true).unwrap();
    renderer.update_flow(false).unwrap();
    assert!(
        !renderer.can_interpolate(),
        "one frame is not enough to interpolate"
    );
    renderer.upload(&b, crop, true).unwrap();
    renderer.update_flow(false).unwrap();
    assert!(renderer.can_interpolate());

    // Output 1:1 (scaler Off, monitor = game size) so pixel positions line up.
    let (out, rtv) = output_target(&device, sw, sh, DXGI_FORMAT_B8G8R8A8_UNORM);
    let settings = Settings {
        scaler: ScalerKind::Off,
        sharpness: 0.0,
        ..Settings::default()
    };
    renderer
        .render(&rtv, sw, sh, &settings, FrameSource::Interp(0.5))
        .unwrap();

    let y = 180;
    // Interpolated square should cover x = 216..280.
    let leading = brightness(&device, &ctx, &out, 270, y); // only in frame B
    let trailing_gap = brightness(&device, &ctx, &out, 206, y); // only in frame A
    let middle = brightness(&device, &ctx, &out, 248, y); // in both
    assert!(
        middle > 600,
        "square centre should stay white, got {middle}"
    );
    assert!(
        leading > 500,
        "leading edge should be white (motion-compensated), got {leading}"
    );
    assert!(
        trailing_gap < 250,
        "old position should be cleared, got {trailing_gap}"
    );

    // t = 0 and t = 1 reproduce the real frames.
    renderer
        .render(&rtv, sw, sh, &settings, FrameSource::Interp(0.0))
        .unwrap();
    assert!(
        brightness(&device, &ctx, &out, 206, y) > 600,
        "t=0 should match the previous frame"
    );
    renderer
        .render(&rtv, sw, sh, &settings, FrameSource::Interp(1.0))
        .unwrap();
    assert!(
        brightness(&device, &ctx, &out, 290, y) > 600,
        "t=1 should match the newest frame"
    );
}

/// The whole background scrolls 16 px while a HUD bar (with fine detail) stays put.
/// Generated frames must show the HUD exactly as it is, not warped along with the scene.
#[test]
fn frame_generation_keeps_static_hud_crisp() {
    let (device, ctx) = warp_device();
    let mut renderer = Renderer::new(&device, &ctx, false).expect("renderer");
    let (sw, sh) = (640u32, 360u32);
    let hud = |x: u32, y: u32| -> Option<u8> {
        // HUD: y 300..330, x 40..400, vertical 2-px stripes (like text).
        if (300..330).contains(&y) && (40..400).contains(&x) {
            Some(if (x / 2) % 2 == 0 { 250 } else { 20 })
        } else {
            None
        }
    };
    let frame = |scroll: u32| {
        let mut px = vec![0u8; (sw * sh * 4) as usize];
        for y in 0..sh {
            for x in 0..sw {
                let i = ((y * sw + x) * 4) as usize;
                let v = hud(x, y).unwrap_or_else(|| {
                    // Scrolling textured scene.
                    let sx = x + 1000 - scroll;
                    (((sx / 8) * 37 + (y / 8) * 91) % 160 + 40) as u8
                });
                px[i..i + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        texture(
            &device,
            sw,
            sh,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_BIND_SHADER_RESOURCE.0 as u32,
            Some(&px),
            4,
        )
    };
    let crop = Rect {
        x: 0,
        y: 0,
        w: sw as i32,
        h: sh as i32,
    };
    renderer.upload(&frame(0), crop, true).unwrap();
    renderer.update_flow(false).unwrap();
    renderer.upload(&frame(16), crop, true).unwrap();
    renderer.update_flow(false).unwrap();
    assert!(renderer.can_interpolate());

    let (out, rtv) = output_target(&device, sw, sh, DXGI_FORMAT_B8G8R8A8_UNORM);
    let settings = Settings {
        scaler: ScalerKind::Off,
        sharpness: 0.0,
        ..Settings::default()
    };
    renderer
        .render(&rtv, sw, sh, &settings, FrameSource::Interp(0.5))
        .unwrap();

    let mut worst = 0i32;
    let mut bad = Vec::new();
    let mut checked = 0;
    for y in (304..326).step_by(5) {
        for x in (60..380).step_by(3) {
            let want = hud(x, y).unwrap() as i32 * 3;
            let got = brightness(&device, &ctx, &out, x, y) as i32;
            checked += 1;
            if (want - got).abs() > 30 {
                bad.push(format!("({x},{y}) want {want} got {got}"));
            }
            worst = worst.max((want - got).abs());
        }
    }
    // Diagnostics: motion vectors (finest level, half res) inside the HUD and in the scene.
    let fs = renderer.flow.as_ref().unwrap();
    let finest = &fs.flow[fs.start];
    let flow_at = |x: u32, y: u32| {
        let p = read_raw(&device, &ctx, &finest.tex, x, y, 4);
        (
            half_to_f32(u16::from_le_bytes([p[0], p[1]])),
            half_to_f32(u16::from_le_bytes([p[2], p[3]])),
        )
    };
    let hud_flow: Vec<String> = [(60u32, 157u32), (110, 157), (150, 160), (190, 155)]
        .iter()
        .map(|&(x, y)| format!("{:?}", flow_at(x, y)))
        .collect();
    let scene_flow = format!("{:?}", flow_at(160, 60));
    assert!(
        worst <= 30,
        "HUD pixels changed by up to {worst}: {} of {checked} bad, e.g. {} | HUD flow {} | scene flow {}",
        bad.len(),
        bad.iter().take(10).cloned().collect::<Vec<_>>().join(", "),
        hud_flow.join(" "),
        scene_flow
    );
}
